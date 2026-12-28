"""Build isolated kernel and session comparisons. Run with Python 3.11+."""
import csv
import itertools
import os
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[3]
sys.path.insert(0, str(ROOT / "crates/wmedia_bench/tools/common"))
import cpu_load

OUT = ROOT / "target" / "simd-comparison"
METHODS = ("scalar", "hand", "library")


def replace(path, before, after, count=1):
    text = path.read_text()
    if text.count(before) != count:
        raise ValueError(f"{path}: expected {count} instances of {before!r}")
    path.write_text(text.replace(before, after))


def prepare():
    # Never edit original source files, even when a build or timing run fails.
    WORK.mkdir(parents=True)
    for name in ("Cargo.lock", "Cargo.toml", "rust-toolchain.toml"):
        shutil.copyfile(ROOT / name, WORK / name)
    for name in ("crates", "tests/external_codec"):
        shutil.copytree(ROOT / name, WORK / name, ignore=shutil.ignore_patterns("target", ".runs"))
    shutil.copytree(HERE, DSP / "experiment")
    with (DSP / "lib.rs").open("a") as f:
        f.write("\n/// Experiment only.\npub mod experiment;\n")
    replace(DSP / "pixel/mod.rs", "mod layout;", "pub(crate) mod layout;")
    replace(DSP / "pixel/layout.rs", "mod simd {", "pub(crate) mod simd {", 2)
    replace(DSP / "pixel/layout.rs", "pub(super)", "pub(crate)", 4)
    replace(DSP / "dct4.rs", "mod avx2 {", "pub(crate) mod avx2 {")
    replace(DSP / "dct4.rs", "pub(super)", "pub(crate)", 2)
    replace(DSP / "dct4.rs", "fn check(", "pub(crate) fn check(")
    replace(DSP / "dct4/plan.rs", "use super::Rotations;",
            "use crate::experiment::Backend as Rotations;")
    replace(SCALE / "src/lib.rs", "use wmedia_dsp::pixel::{Layout, Matrix};",
            "use wmedia_dsp::{experiment::Backend as Layout, pixel::Matrix};")
    for name in ("scalar_blocks", "correlate"):
        replace(DSP / "opus.rs", f"fn {name}<", f"pub(crate) fn {name}<")
    replace(DSP / "opus.rs", "pub fn pitch_xcorr(",
            "pub fn pitch_xcorr(x:&[f32],y:&[f32],out:&mut [f32]) {\n"
            "    include!(\"pitch.in\");\n}\n"
            "pub(crate) fn original(")
    # Add two drivers to the scratch crate, using only locked workspace packages.
    with (SCALE / "Cargo.toml").open("a") as f:
        f.write("\nwmedia_opus.workspace = true\nwmedia_audio.workspace = true\n")
    for name in ("kernels", "sessions"):
        (SCALE / "src/bin").mkdir(exist_ok=True)
        shutil.copyfile(HERE / f"{name}.rs", SCALE / f"src/bin/{name}.rs")
    replace(WORK / "Cargo.lock", 'name = "wmedia_scale"\nversion = "0.1.0"\ndependencies = [\n "wmedia_core",\n "wmedia_dsp",',
            'name = "wmedia_scale"\nversion = "0.1.0"\ndependencies = [\n "wmedia_audio",\n "wmedia_core",\n "wmedia_dsp",\n "wmedia_opus",')


def build(method, binary):
    (DSP / "experiment/choice.in").write_text(f"Self::{method}()\n")
    expr = "original(x,y,out)" if method == "library" else "crate::experiment::Backend::detect().corr(x,y,out)"
    (DSP / "pitch.in").write_text(expr + "\n")
    start = time.monotonic()
    subprocess.run(["cargo", "build", "--locked", "--release", "-p", "wmedia_scale",
                    "--bin", binary], cwd=WORK, check=True)
    seconds = time.monotonic() - start
    dest = OUT / (method if binary == "sessions" else binary)
    shutil.copyfile(WORK / "target/release" / binary, dest)
    dest.chmod(0o755)
    print("build", dest.name, round(seconds, 3), dest.stat().st_size, flush=True)


def run(binary, *args):
    return subprocess.check_output([OUT / binary, *args], cwd=OUT, text=True)


def summarize(path):
    data = {}
    with path.open() as f:
        for name, seq, backend, ns in csv.reader(f):
            row = data.setdefault(name, {}).setdefault(seq, {})
            if backend in row or float(ns) <= 0:
                raise ValueError("invalid trial")
            row[backend] = float(ns)
    kinds = set(METHODS)
    if len(data) == 19:
        kinds.add("direct")
        count = 20
    elif len(data) == 8:
        count = 18
    else:
        raise ValueError(f"{path}: incomplete case list")
    print("Case                 portable ns    hand ns library ns   paired Δ [Q1, Q3]    fixed ISA Δ")
    for name, rounds in data.items():
        rows = list(rounds.values())
        if set(rounds) != set(map(str, range(count))) or any(r.keys() != kinds for r in rows):
            raise ValueError(f"{path}: missing or unexpected trial for {name}")

        def median(key):
            return statistics.median(r[key] for r in rows)

        def delta(key):
            return [100*(r[key]/r["hand"]-1) for r in rows]

        ratio = delta("library")
        q = statistics.quantiles(ratio, n=4)
        direct = statistics.median(delta("direct")) if "direct" in rows[0] else None
        print(f"{name:20} {median('scalar'):10.1f} {median('hand'):10.1f} "
              f"{median('library'):10.1f} {statistics.median(ratio):+6.1f}% "
              f"[{q[0]:+.1f},{q[2]:+.1f}]", "" if direct is None else f"{direct:+.1f}%")


def sessions(guard, warm=False):
    outputs = [subprocess.check_output([OUT / m, "check"]) for m in METHODS]
    if not outputs[0] or len(set(outputs)) != 1:
        raise ValueError("Session outputs differ")
    print("Session outputs match", len(outputs[0]), "bytes", flush=True)
    orders = list(itertools.permutations(METHODS))

    def measure(order, i):
        if warm:
            run(METHODS[i % 3], "time")
        for method in order:
            yield method, run(method, "time")

    path = OUT / ("warm.csv" if warm else "sessions.csv")
    with path.open("x") as f:
        for i, order in enumerate(orders * 3):
            group = guard.run(("simd", path.stem, i), lambda: measure(order, i))
            for method, output in group:
                lines = output.splitlines()
                if len(lines) != 8:
                    raise ValueError("missing integration case")
                for line in lines:
                    case, ns = line.split()
                    print(case, i, method, ns, sep=",", file=f)
            f.flush()
            print("Session round", i + 1, flush=True)
    summarize(path)


def measure_all():
    guard = cpu_load.LoadGuard(OUT / "load.csv")

    def kernels():
        yield run("kernels")

    rows, = guard.run(("simd", "kernels", 0), kernels)
    if len(rows.splitlines()) != 19 * 4 * 20:
        raise ValueError("missing kernel trials")
    (OUT / "kernels.csv").write_text(rows)
    summarize(OUT / "kernels.csv")
    sessions(guard)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--warm":
        OUT = Path(sys.argv[2]).resolve()
        sessions(cpu_load.LoadGuard(OUT / "warm-load.csv"), warm=True)
    elif len(sys.argv) > 1:
        for path in sys.argv[1:]:
            summarize(Path(path))
    else:
        OUT.mkdir(parents=True, exist_ok=True)
        OUT = Path(tempfile.mkdtemp(dir=OUT))
        WORK = OUT / "workspace"
        DSP = WORK / "crates/wmedia_dsp/src"
        SCALE = WORK / "crates/wmedia_scale"
        os.environ["CARGO_TARGET_DIR"] = str(WORK / "target")
        print(OUT, platform.platform(), subprocess.check_output(["rustc", "-V"], text=True), flush=True)
        prepare()
        build("scalar", "kernels")
        for method in METHODS:
            build(method, "sessions")
        measure_all()
