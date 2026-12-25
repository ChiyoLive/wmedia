"""Check encoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import os
from pathlib import Path
import re
from statistics import geometric_mean
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
from corpus_manifest import DEFAULT, load
import process
import records
import streams

RESULTS = records.BENCH / "research/video/enc/results.csv"
UNITS = {"fps": "1/s", "cpu": "ms/frame", "memory": "MiB", "first_packet": "ms",
         "latency_p50": "ms", "latency_p95": "ms", "latency_p99": "ms"}
RECORDS = records.Records("encoder", ("gpu", "driver", "encoder", "backend", "version", "input_id", "input_sha256",
                                      "settings"),
                          ("gpu", "input_id", "input_sha256", "settings", "backend"), UNITS,
                          # FFmpeg gives NVENC no pictures from Direct3D 12, so one run serves both.
                          free=("backend",))
# Encoded pictures stay on the GPU between the decoder and the encoder. The clip starts in CPU memory.
STREAMS = ("bunny-60", "minetest-60")
CLIPS = ("freedoom-long",)
BACKENDS = ("nvenc-d3d12", "nvenc-d3d11")
REFERENCE = "nvenc-d3d11"
QP = 28
FPS = 60
# What the settings of our driver mean to FFmpeg. It would give each picture type its own QP.
NVENC = ["-c:v", "h264_nvenc", "-preset", "p4", "-profile:v", "high", "-g", 120, "-rc", "constqp", "-qp", QP,
         "-i_qfactor", 1, "-i_qoffset", 0, "-b_qfactor", 1, "-b_qoffset", 0]
SETTINGS = {"live": ["-tune", "ll", "-bf", 0], "recording": ["-tune", "hq", "-bf", 2]}
FRAMES = 480
# How many times as long the longer of two runs is.
REPEAT = 5
# Same settings, same work: how far our stream may be from FFmpeg's.
SIZE = 0.01
PSNR = 0.1


@dataclass
class Input:
    name: str
    sha: str
    path: Path
    size: str = ""  # Of raw pictures, blank for a stream

    def backends(self, chosen):
        """NVENC takes pictures in CPU memory only through Direct3D 11."""
        return [b for b in chosen if not self.size or b == "nvenc-d3d11"]

    def source(self):
        """Input options of FFmpeg."""
        if not self.size:
            return ["-i", self.path]
        return ["-stream_loop", -1, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", self.size, "-r", FPS, "-i", self.path]


def inputs(args):
    """The inputs of a run, from the locked tables."""
    locked = streams.pinned()
    found = [Input(name, locked[name]["stream_sha256"], streams.stream_path(locked[name], args.root)) for name in STREAMS]
    clips = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(DEFAULT), clips)
    found += [Input(name, clips[name]["pixel_sha256"], corpus.clip_path(clips[name], args.root),
                    "{width}x{height}".format(**clips[name])) for name in CLIPS]
    return [i for i in found if not args.input or i.name in args.input]


def ready(source):
    if not source.path.exists():
        tool = "corpus.py sync --clip" if source.size else "streams.py sync --stream"
        raise ValueError(f"{source.name} is missing. Run tools/common/{tool} {source.name}")


def wmedia(args, source, backend, settings, *rest):
    size = ["--size", source.size] if source.size else []
    return [args.bin, "enc", "h264", "run", source.path, *size, "--backend", backend, "--settings", settings,
            "--qp", QP, "--fps", FPS, *rest]


def ffmpeg(source, settings, frames, *output):
    hardware = [] if source.size else ["-hwaccel", "d3d11va", "-hwaccel_output_format", "d3d11"]
    return ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-y", "-benchmark", *hardware, *source.source(),
            "-fps_mode", "passthrough", "-frames:v", frames, *NVENC, *SETTINGS[settings], *output]


def execute(cmd):
    """Run a program and return its log, CPU seconds and peak memory in MiB."""
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        try:
            _, cpu, memory = process.timed(cmd, log)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(f"{Path(str(cmd[0])).stem} failed: {log.read().strip()[-300:]}") from error
        log.seek(0)
        return log.read(), cpu, memory


def values(text):
    """The key=value lines of the driver."""
    return dict(line.split("=", 1) for line in text.splitlines() if re.match(r"[a-z0-9_]+=", line))


def quality(source, stream):
    """PSNR of the coded pictures. Fails if FFmpeg cannot decode all of them."""
    # Raw streams have no times. The number of the picture takes their place.
    graph = "[0:v]setpts=N/60/TB[a];[1:v]setpts=N/60/TB[b];[a][b]psnr=shortest=1"
    text, *_ = execute(["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-xerror", "-err_detect", "explode",
                        "-f", "h264", "-i", stream, *source.source(), "-filter_complex", graph,
                        "-fps_mode", "passthrough", "-f", "null", "-"])
    counted, psnr = re.findall(r"\bframe=\s*(\d+)", text), re.search(r"PSNR .*\baverage:([0-9.]+)", text)
    if not psnr or not counted or int(counted[-1]) != FRAMES:
        raise ValueError(f"FFmpeg decodes {counted[-1] if counted else 'no'} pictures instead of {FRAMES}")
    return float(psnr[1])


def compare(ours, other):
    """What is wrong with our stream next to that of the reference, or nothing. Both are bytes and PSNR."""
    size, psnr = ours[0] / other[0] - 1, ours[1] - other[1]
    if abs(size) > SIZE or abs(psnr) > PSNR:
        return f"has {size:+.1%} bytes and {psnr:+.2f} dB next to FFmpeg, so the settings differ"
    return ""


def verify(args, source, settings):
    """Encode one input with everybody and yield what is wrong."""
    with tempfile.TemporaryDirectory() as folder:
        def result(name, cmd):
            path = Path(folder) / f"{name}.h264"
            # The driver checks the times and the number of the packets.
            execute(cmd(path))
            return path.stat().st_size, quality(source, path)

        other = result("ffmpeg", lambda path: ffmpeg(source, settings, FRAMES, "-f", "h264", path))
        for backend in source.backends(args.backend):
            try:
                text = compare(result(backend, lambda path: wmedia(args, source, backend, settings, "--frames", FRAMES,
                                                                   "--output", path)), other)
            except ValueError as error:
                text = str(error)
            if text:
                yield f"{source.name} for {settings} on {backend} {text}"


def check(args, sources):
    jobs = [(source, settings) for source in sources for settings in args.settings]
    # Consumer GPUs allow only a few sessions at once.
    with ThreadPoolExecutor(2) as pool:
        found = [text for texts in pool.map(lambda job: list(verify(args, *job)), jobs) for text in texts]
    count = sum(len(source.backends(args.backend)) for source, _ in jobs)
    print("\n".join([*found, f"{len(found)} of {count} streams are wrong"]), flush=True)
    return not found


def run_wmedia(args, source, backend, settings, frames, about):
    text, cpu, memory = execute(wmedia(args, source, backend, settings, "--frames", frames))
    result = values(text)
    if int(result["frames"]) != frames:
        raise ValueError(f"{source.name}: wmedia returned {result['frames']} pictures")
    about.update({k: result[k] for k in ("gpu", "driver")})
    return {"fps": frames / float(result["seconds"]), "cpu": cpu * 1000 / frames, "memory": memory,
            "first_packet": float(result["first_packet_ms"])}


def run_ffmpeg(source, settings, frames):
    text, cpu, memory = execute(ffmpeg(source, settings, frames, "-f", "null", "-"))
    # Like the time of our driver, this leaves out starting the process.
    seconds, counted = re.search(r"\brtime=([0-9.]+)", text), re.findall(r"\bframe=\s*(\d+)", text)
    if not seconds or not counted or int(counted[-1]) != frames:
        raise ValueError(f"{source.name}: unexpected output of FFmpeg")
    return {"fps": frames / float(seconds[1]), "cpu": cpu * 1000 / frames, "memory": memory}


def latency(args, source, backend, settings):
    """From submitting a picture to its packet when pictures come at the frame rate, as in a live program."""
    result = values(execute(wmedia(args, source, backend, settings, "--frames", FRAMES, "--paced"))[0])
    return {f"latency_p{p}": float(result[f"latency_p{p}_ms"]) for p in (50, 95, 99)}


def longer(source, folder):
    """The same stream several times in a row. Each begins with an IDR picture and its parameter sets."""
    if source.size:
        return source
    path = Path(folder) / f"{source.name}.h264"
    data = source.path.read_bytes()
    with path.open("wb") as file:
        for _ in range(REPEAT):
            file.write(data)
    return Input(source.name, source.sha, path)


def measure(args, version, source, settings):
    """The rows of one input with one group of settings."""
    lengths, about = [FRAMES, FRAMES * REPEAT], {}
    backends = source.backends(args.backend)
    with tempfile.TemporaryDirectory() as folder:
        files = [source, longer(source, folder)]

        def side(run):
            return lambda: [run(f, n) for f, n in zip(files, lengths, strict=True)]

        def ours(backend):
            return side(lambda f, n: run_wmedia(args, f, backend, settings, n, about))
        sides = {"ffmpeg": side(lambda f, n: run_ffmpeg(f, settings, n)), **{b: ours(b) for b in backends}}
        samples = records.alternate(sides, args.rounds)
    rows = []
    for name, runs in samples.items():
        # First the medians, because the CPU time to start varies.
        short, long = map(records.middle, zip(*runs, strict=True))
        result = records.difference(short, long, lengths, ("first_packet",))
        encoder, backend = ("ffmpeg", REFERENCE) if name == "ffmpeg" else (records.OURS, name)
        if encoder == records.OURS:
            result |= latency(args, source, backend, settings)
        rows += RECORDS.rows(args, version, result, **about, encoder=encoder, backend=backend, input_id=source.name,
                             input_sha256=source.sha, settings=settings)
    return rows


def speed(args, sources):
    version = records.versions(args.save)
    if not check(args, sources):
        raise ValueError("a wrong encoder has no speed")
    measured = []
    for source in sources:
        for settings in args.settings:
            measured += measure(args, version, source, settings)
            print(f"{source.name} for {settings}", file=sys.stderr, flush=True)
    print(table(measured))
    if args.save:
        RECORDS.append(args.results, measured)
    return True


def table(rows):
    """Markdown with our value, FFmpeg's and the ratio of the speeds."""
    lines = ["| Input | Settings | Backend | fps, wmedia / FFmpeg | Ratio | CPU ms per frame | Memory MiB "
             "| Latency p50 / p95 / p99 ms | First packet ms |",
             "|---|---|---|---:|---:|---:|---:|---:|---:|"]
    ratios = defaultdict(list)
    for key, (ours, other) in RECORDS.points(rows).items():
        point, ratio = RECORDS.names(key), ours["fps"] / other["fps"]
        ratios[point["backend"]].append(ratio)
        delays = " / ".join(f"{ours[f'latency_p{p}']:.1f}" for p in (50, 95, 99))
        lines.append(f"| {point['input_id']} | {point['settings']} | {point['backend']} "
                     f"| {ours['fps']:.0f} / {other['fps']:.0f} | {ratio:.0%} | {ours['cpu']:.2f} / {other['cpu']:.2f} "
                     f"| {ours['memory']:.0f} / {other['memory']:.0f} | {delays} | {ours['first_packet']:.0f} |")
    means = ", ".join(f"{geometric_mean(v):.0%} for {k}" for k, v in ratios.items())
    cards = " and ".join(sorted({f"{r['gpu']} with driver {r['driver']}" for r in rows}))
    return "\n".join(lines) + f"\n\n{cards}. Mean speed relative to FFmpeg: {means}."


def describe(point):
    return "{input_id} for {settings} on {backend}".format(**point)


def report(args, sources):
    names = {source.name for source in sources}

    def wanted(row):
        return (row["input_id"] in names and row["settings"] in args.settings
                and (row["encoder"] == "ffmpeg" or row["backend"] in args.backend))
    return RECORDS.report(args.results, args.machine, wanted, table, describe)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "speed", "report"))
    parser.add_argument("--root", type=Path, default=corpus.cache_root(),
                        help="cache directory (default: WMEDIA_CORPUS_DIR or ~/.cache/wmedia/corpus)")
    parser.add_argument("--bin", type=Path, default=Path("target/release/wmedia_bench" + (".exe" if os.name == "nt" else "")),
                        help="release build")
    parser.add_argument("--input", action="append", choices=(*STREAMS, *CLIPS), help="only these inputs")
    parser.add_argument("--backend", action="append", choices=BACKENDS, help="who encodes, by default all")
    parser.add_argument("--settings", action="append", choices=SETTINGS, help="how to encode, by default all")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--save", action="store_true", help="speed: append to the results")
    parser.add_argument("--results", type=Path, default=RESULTS)
    parser.add_argument("--machine", help="report: name of the processor if not this one")
    args = parser.parse_args()
    args.root, args.bin = args.root.expanduser(), args.bin.resolve()
    args.backend, args.settings = args.backend or list(BACKENDS), args.settings or list(SETTINGS)
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    try:
        sources = [s for s in inputs(args) if s.backends(args.backend)]
        if not sources:
            raise ValueError("this backend takes none of the inputs")
        if args.action != "report":
            for source in sources:
                ready(source)
        ok = {"check": check, "speed": speed, "report": report}[args.action](args, sources)
    except (OSError, ValueError, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
    sys.exit(not ok)


if __name__ == "__main__":
    main()
