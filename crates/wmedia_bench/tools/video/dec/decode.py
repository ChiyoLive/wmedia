"""Check decoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
import csv
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from datetime import date
import hashlib
import os
from pathlib import Path
import re
from statistics import geometric_mean, median
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import process
import streams

BENCH = Path(__file__).resolve().parents[3]
RESULTS = BENCH / "research/video/dec/results.csv"
# One metric per row, so a new metric needs no new column. Raise the number
# when a metric changes its meaning.
SCHEMA = "1"
FIELDS = ("schema,date,commit,machine,decoder,backend,version,stream_id,stream_sha256,threads,rounds,"
          "metric,value,unit").split(",")
UNITS = {"fps": "1/s", "cpu": "ms/frame", "memory": "MiB", "delay": "packets",
         "latency_p95": "ms", "latency_p99": "ms", "first_frame": "ms"}
KEY = ("machine", "stream_id", "stream_sha256", "threads", "backend")
RECORD = ("date", "commit")
# What FFmpeg calls the same way to decode. Its pictures stay on the GPU like ours.
FFMPEG = {"software": [], **{name: ["-hwaccel", name + "va", "-hwaccel_output_format", name]
                             for name in ("d3d12", "d3d11")}}
SLOWER = 0.95
# How often a GPU decodes the same stream in a row for the longer of two runs.
REPEAT = 5


def binary():
    return Path("target/release/wmedia_bench" + (".exe" if os.name == "nt" else "")).resolve()


def path_of(args, row):
    if "path" in row:
        return row["path"]
    path = streams.stream_path(row, args.root)
    if not path.exists():
        raise ValueError(f"{row['stream_id']} is missing. Run tools/common/streams.py sync")
    return path


def wmedia(args, row, command, *rest, threads):
    # One thread means the calling thread, without a pool.
    return [args.bin, "dec", row["codec"], command, path_of(args, row), *rest,
            "--backend", args.backend, "--threads", 0 if threads == 1 else threads]


def values(text):
    """The key=value lines of the driver."""
    return dict(line.split("=", 1) for line in text.splitlines() if re.match(r"[a-z0-9_]+=", line))


def problem(args, row, threads):
    """Decode once and compare all samples. Return what is wrong, or nothing."""
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        cmd = list(map(str, wmedia(args, row, "run", "--output", "-", threads=threads)))
        with subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=log) as proc:
            sha = hashlib.file_digest(proc.stdout, "sha256").hexdigest()
        log.seek(0)
        text = log.read()
    if proc.returncode:
        return f"failed: {text.strip()[-300:]}"
    result = values(text)
    if "unsupported" in result:
        return "" if row["needs"] else f"rejected: {result['unsupported']}"
    if result["damaged"] != "0":
        return f"{result['damaged']} pictures of an intact stream are marked as damaged"
    return "" if sha == row["output_sha256"] else "wrong pictures. Find the first with the compare command"


def survives(args, row, threads, seed):
    """Decode a damaged copy. Only a crash or a hang counts."""
    cmd = list(map(str, wmedia(args, row, "damage", seed, threads=threads)))
    try:
        done = subprocess.run(cmd, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True, timeout=120)
    except subprocess.TimeoutExpired:
        return "hangs"
    return f"failed: {done.stderr.strip()[-300:]}" if done.returncode else ""


def check(args, rows):
    jobs = [(row, threads) for row in rows.values() for threads in args.threads]

    def run(job):
        row, threads = job
        if args.damage is not None:
            return survives(args, row, threads, args.damage)
        return problem(args, row, threads)

    bad = 0
    # A GPU has one or two decoders, whatever the processor can do.
    workers = max(1, (os.cpu_count() or 2) // 2) if args.backend == "software" else 3
    with ThreadPoolExecutor(workers) as pool:
        for (row, threads), text in zip(jobs, pool.map(run, jobs), strict=True):
            if text:
                bad += 1
                print(f"{row['stream_id']} with {threads} threads {text}", flush=True)
    lacking = sum(bool(row["needs"]) for row in rows.values())
    print(f"{len(rows)} streams, {lacking} with features that a decoder may reject, {bad} of {len(jobs)} runs failed")
    return not bad


def run_wmedia(args, row, threads):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(wmedia(args, row, "run", threads=threads), log)
        log.seek(0)
        result = values(log.read())
    frames = int(result["frames"])
    if frames != int(row["frames"]) or "unsupported" in result:
        raise ValueError(f"{row['stream_id']}: wmedia returned {frames} pictures")
    return {"fps": frames / float(result["seconds"]), "cpu": cpu * 1000 / frames, "memory": memory,
            "delay": int(result["delay_packets"]), "latency_p95": float(result["latency_p95_ms"]),
            "latency_p99": float(result["latency_p99_ms"]), "first_frame": float(result["first_frame_ms"])}


def run_ffmpeg(args, row, threads):
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-benchmark", "-threads", threads,
           *FFMPEG[args.backend], "-i", path_of(args, row), "-fps_mode", "passthrough", "-f", "null", "-"]
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        _, cpu, memory = process.timed(cmd, log)
        log.seek(0)
        text = log.read()
    # Like the time of our driver, this leaves out starting the process.
    seconds = re.search(r"\brtime=([0-9.]+)", text)
    counted = re.findall(r"\bframe=\s*(\d+)", text)
    if not seconds or not counted or counted[-1] != row["frames"]:
        raise ValueError(f"{row['stream_id']}: unexpected output of FFmpeg")
    frames = int(row["frames"])
    return {"fps": frames / float(seconds[1]), "cpu": cpu * 1000 / frames, "memory": memory}


DECODERS = {"wmedia": run_wmedia, "ffmpeg": run_ffmpeg}


def repeated(args, row, folder):
    """The same stream several times in a row. Each begins with an IDR picture and its parameter sets."""
    path = Path(folder) / f"{row['stream_id']}.{row['codec']}"
    data = path_of(args, row).read_bytes()
    with path.open("wb") as file:
        for _ in range(REPEAT):
            file.write(data)
    return row | {"path": path, "frames": str(int(row["frames"]) * REPEAT)}


def middle(runs):
    """The median of each metric. Neither side may profit from one lucky run."""
    return {metric: median(run[metric] for run in runs) for metric in runs[0]}


def difference(short, long, frames):
    """Values for the pictures that the longer stream has more. `frames` are the pictures of both.

    Creating a decoder on a GPU takes as long as many pictures, and the two
    programs start their clocks at different points. The difference of two
    runs has neither.
    """
    n, m = frames
    seconds = (m / long["fps"] - n / short["fps"]) / (m - n)
    cpu = (m * long["cpu"] - n * short["cpu"]) / (m - n)
    if min(seconds, cpu) <= 0:
        raise ValueError(f"the longer stream took less time ({seconds:.2g} s) or CPU time ({cpu:.2g} ms) per picture")
    first = {k: v for k, v in short.items() if k == "first_frame"}
    return long | first | {"fps": 1 / seconds, "cpu": cpu}


def output(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, cwd=BENCH).stdout


def speed(args, rows):
    changed = bool(output("git", "status", "--porcelain", "--untracked-files=no").strip())
    if args.save and changed:
        raise ValueError("commit first, so that the record names what was measured")
    versions = {"wmedia": output("git", "rev-parse", "--short=10", "HEAD").strip() + ("-dirty" if changed else ""),
                "ffmpeg": output("ffmpeg", "-version").split()[2]}
    base = {"schema": SCHEMA, "date": date.today().isoformat(), "commit": versions["wmedia"],
            "machine": process.machine(), "backend": args.backend, "rounds": args.rounds}
    lacking = [name for name, row in rows.items() if row["needs"]]
    if lacking:
        raise ValueError(f"cannot time streams that a decoder may reject: {', '.join(lacking)}")
    if not check(args, rows):
        raise ValueError("a wrong decoder has no speed")
    measured = []
    for name, row in rows.items():
        for threads in args.threads:
            samples = defaultdict(list)
            with tempfile.TemporaryDirectory() as folder:
                lengths = [row] if args.backend == "software" else [row, repeated(args, row, folder)]
                for n in range(args.rounds):
                    order = list(DECODERS)
                    for decoder in order[::-1] if n % 2 else order:
                        samples[decoder].append([DECODERS[decoder](args, r, threads) for r in lengths])
            for decoder, runs in samples.items():
                # First the medians, because the CPU time to start varies.
                result, *longer = map(middle, zip(*runs, strict=True))
                if longer:
                    result = difference(result, *longer, [int(r["frames"]) for r in lengths])
                for metric, value in result.items():
                    measured.append({**base, "decoder": decoder, "version": versions[decoder], "stream_id": name,
                                     "stream_sha256": row["stream_sha256"], "threads": str(threads),
                                     "metric": metric, "value": f"{value:.4g}", "unit": UNITS[metric]})
            print(f"{name} with {threads} threads", file=sys.stderr, flush=True)
    print(table(measured))
    if args.save:
        append(args.results, measured)
    return True


def append(path, rows):
    new = not path.exists()
    if not new:
        read(path)
    path.parent.mkdir(parents=True, exist_ok=True)
    with path.open("a", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, FIELDS, lineterminator="\n")
        if new:
            writer.writeheader()
        writer.writerows(rows)


def read(path):
    with path.open(newline="", encoding="utf-8") as file:
        reader = csv.DictReader(file)
        if reader.fieldnames != FIELDS:
            raise ValueError(f"{path}: unexpected columns")
        rows = list(reader)
    if any(row["schema"] != SCHEMA for row in rows):
        raise ValueError(f"{path}: rows of another schema")
    return rows


def points(rows):
    """Values of each decoder by stream and thread count."""
    result = defaultdict(lambda: defaultdict(dict))
    for row in rows:
        result[tuple(row[k] for k in KEY)][row["decoder"]][row["metric"]] = float(row["value"])
    return result


def table(rows):
    """Markdown with our value, FFmpeg's and the ratio of the speeds."""
    lines = ["| Stream | Backend | Threads | fps, wmedia / FFmpeg | Ratio | CPU ms per frame | Memory MiB "
             "| Delay in packets | Latency p95 / p99 ms | First frame ms |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|"]
    ratios = defaultdict(list)

    def small(value):
        return f"{value:.1f}" if value >= 1 else f"{value:.2f}"
    for key, sides in points(rows).items():
        ours, other = sides["wmedia"], sides["ffmpeg"]
        ratio = ours["fps"] / other["fps"]
        backend, threads = key[KEY.index("backend")], key[KEY.index("threads")]
        # The first records lack it.
        first = f"{ours['first_frame']:.0f}" if "first_frame" in ours else "–"
        ratios[f"{backend} with {threads}"].append(ratio)
        lines.append(f"| {key[KEY.index('stream_id')]} | {backend} | {threads} "
                     f"| {ours['fps']:.0f} / {other['fps']:.0f} "
                     f"| {ratio:.0%} | {small(ours['cpu'])} / {small(other['cpu'])} "
                     f"| {ours['memory']:.0f} / {other['memory']:.0f} | {ours['delay']:.0f} "
                     f"| {ours['latency_p95']:.1f} / {ours['latency_p99']:.1f} | {first} |")
    means = ", ".join(f"{geometric_mean(v):.0%} for {k}" for k, v in ratios.items())
    return "\n".join(lines) + f"\n\nMean speed relative to FFmpeg by backend and threads: {means}."


def changes(before, after):
    """Points whose speed relative to FFmpeg fell by more than the limit."""
    for key in after.keys() & before.keys():
        commit, old = before[key]
        a, b = (side["wmedia"]["fps"] / side["ffmpeg"]["fps"] for side in (old, after[key]))
        if b < a * SLOWER:
            name, threads, backend = (key[KEY.index(k)] for k in ("stream_id", "threads", "backend"))
            yield f"{name} on {backend} with {threads} threads fell from {a:.0%} at {commit} to {b:.0%}"


def report(args, rows):
    records = defaultdict(list)
    for row in read(args.results):
        if row["machine"] == (args.machine or process.machine()) and row["stream_id"] in rows:
            records[tuple(row[k] for k in RECORD)].append(row)
    if not records:
        raise ValueError("no records of this machine")
    # The file only grows at its end.
    *earlier, last = records
    print(f"{last[0]}, {last[1]}\n\n{table(records[last])}")
    # A record can lack backends, streams or thread counts, so each point has
    # its own predecessor.
    before = {key: (record[1], sides) for record in earlier for key, sides in points(records[record]).items()}
    after = points(records[last])
    slower = sorted(changes(before, after))
    print(f"\n{len(after.keys() & before.keys())} of {len(after)} points have an earlier record. {len(slower)} are "
          f"more than {1 - SLOWER:.0%} slower relative to FFmpeg.")
    print("\n".join(slower))
    return not slower


def thread_counts(text):
    counts = [os.cpu_count() if t == "all" else int(t) for t in text.split(",")]
    if min(counts) < 1:
        raise argparse.ArgumentTypeError("expected positive numbers or all")
    return list(dict.fromkeys(counts))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "speed", "report"))
    streams.add_selection(parser)
    parser.add_argument("--bin", type=Path, default=binary(), help="release build with the rayon feature")
    parser.add_argument("--backend", choices=FFMPEG, default="software", help="check and speed: who decodes")
    parser.add_argument("--threads", type=thread_counts, help="for example 1,4,8,all. Only for software")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--damage", type=int, metavar="SEED", help="check: damage the streams with this seed")
    parser.add_argument("--save", action="store_true", help="speed: append to the results")
    parser.add_argument("--results", type=Path, default=RESULTS)
    parser.add_argument("--machine", help="report: name of the processor if not this one")
    args = parser.parse_args()
    args.root = args.root.expanduser()
    timing = args.action != "check"
    args.set = args.set or ("speed" if timing and not args.stream else None)
    default = "1" if args.backend != "software" else "1,4,8,all" if timing else "1,4"
    args.threads = args.threads or thread_counts(default)
    if args.backend != "software" and args.threads != [1]:
        parser.error("a GPU decodes without threads")
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    try:
        ok = {"check": check, "speed": speed, "report": report}[args.action](args, streams.select(streams.pinned(), args))
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
    sys.exit(not ok)


if __name__ == "__main__":
    main()
