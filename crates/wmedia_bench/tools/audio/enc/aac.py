"""Check the AAC-LC encoder, time it against FFmpeg and follow the results. See the bench README."""
import argparse
import array
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import csv
import hashlib
import math
import os
from pathlib import Path
import random
import re
from statistics import mean
import subprocess
import sys
import tempfile
from typing import NamedTuple

import _common  # noqa: F401
import corpus
from corpus_manifest import DEFAULT, SAMPLE_RATE, load, only
import cpu_load
import process
import records

RESULTS = records.BENCH / "research/audio/enc/results.csv"
RATE = SAMPLE_RATE
# Bytes of a stereo sample as f32.
FRAME = 8
# A decoder returns these samples before the input.
PRIMING = 1024
# Noise-to-mask ratios in dB from the ear model, and the percentage of disturbed frames.
NOISE = {"total": "dB", "typical": "dB", "worst5": "dB", "disturbed": "%", "transient_total": "dB",
         "transient_worst5": "dB"}
UNITS = {"realtime": "s/s", "cpu": "ms/s", "memory": "MiB", "kbps": "kbit/s", **NOISE}
RECORDS = records.Records("encoder", ("encoder", "version", "input_id", "input_sha256", "bitrate"),
                          ("input_id", "input_sha256", "bitrate"), UNITS, speed="realtime")
BITRATES = (96_000, 128_000, 192_000)
# All clips in a row, about three minutes, and how often the longer of two runs has them.
SPEED = "all-sound"
SPEED_BITRATE = 128_000
REPEAT = 5
# More noise than this in dB at the same target is worse. Our streams repeat exactly.
WORSE = 0.1


class Input(NamedTuple):
    name: str
    sha: str
    path: Path

    @property
    def seconds(self):
        return self.path.stat().st_size / FRAME / RATE


def executable(name):
    return records.BENCH.parents[1] / "target/release" / (name + (".exe" if os.name == "nt" else ""))


def run(*args):
    return subprocess.run([str(a) for a in args], check=True, capture_output=True, text=True)


def synthetic(path):
    """Clicks on silence, then plucked strings. Both are hard for transforms."""
    rng = random.Random(1)
    n = RATE * 12
    left, right = [0.0] * n, [0.0] * n
    t = 2000
    while t < n // 2:
        pan = rng.random()
        tones = [rng.uniform(1500, 7000) for _ in range(5)]
        for i in range(1500):
            v = sum(math.sin(2 * math.pi * f * i / RATE) for f in tones) * 0.15
            v = (v + rng.uniform(-0.6, 0.6)) * math.exp(-i / 200) * 0.6
            left[t + i] += v * (1 - pan * 0.7)
            right[t + i] += v * (0.3 + pan * 0.7)
        t += rng.randint(4000, 14000)
    t = n // 2
    while t < n:
        f, pan = 110 * 2 ** (rng.randint(0, 36) / 12), rng.random()
        parts = [(2 * math.pi * f * h / RATE, h**-0.7) for h in range(1, 13) if f * h < 16000]
        for i in range(min(24000, n - t)):
            v = 0.12 * math.exp(-i / 9000) * sum(g * math.sin(w * i) for w, g in parts)
            left[t + i] += v * (1 - pan * 0.6)
            right[t + i] += v * (0.4 + pan * 0.6)
        t += rng.randint(5000, 9000)
    pcm = array.array("f")
    for pair in zip(left, right):
        pcm.extend(max(-1.0, min(1.0, v)) for v in pair)
    path.write_bytes(pcm.tobytes())


def clips(args):
    """The locked sound clips, checked against the lock. Never downloads."""
    pinned = load(args.manifest.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(args.manifest), pinned)
    found = []
    for name, row in only(pinned, "audio").items():
        path = corpus.audio_path(row, args.root)
        if not path.exists():
            raise ValueError(f"{name} is missing. Run tools/common/corpus.py sync --media audio")
        corpus.sound(row, path)
        found.append(Input(name, row["audio_sha256"], path))
    return found


def inputs(args, folder):
    """Everything that `check` and `quality` encode."""
    if args.file:
        found = []
        for i, source in enumerate(args.file):
            path = folder / f"{i}.f32"
            run("ffmpeg", "-v", "error", "-t", 30, "-i", source, "-map", "0:a:0", "-ar", RATE, "-ac", 2, "-f", "f32le", path)
            found.append(Input(source.stem, corpus.digest(path), path))
    else:
        path = folder / "synthetic.f32"
        synthetic(path)
        found = [Input("synthetic", corpus.digest(path), path), *clips(args)]
    if missing := set(args.input).difference(i.name for i in found):
        raise ValueError(f"unknown input: {', '.join(sorted(missing))}")
    return [i for i in found if not args.input or i.name in args.input]


def ours(args, source, bitrate, *rest):
    return [args.bin, "enc", "aac", "run", source, "--bitrate", bitrate, *rest]


def theirs(args, source, bitrate, *rest):
    return ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-y", "-threads", 1, "-f", "f32le", "-ar", RATE, "-ac", 2,
            "-i", source, "-c:a", args.encoder, "-b:a", bitrate, "-threads", 1, *rest]


def coded(args, side, source, bitrate, folder):
    """Encode a clip and decode it with FFmpeg. Return the stream and its samples."""
    stream = folder / f"{source.name}.{side}.{bitrate}.aac"
    decoded = stream.with_suffix(".f32")
    if side == records.OURS:
        run(*ours(args, source.path, bitrate, "--output", stream))
    else:
        run(*theirs(args, source.path, bitrate, "-f", "adts", stream))
    if errors := run("ffmpeg", "-v", "error", "-y", "-f", "aac", "-i", stream, "-f", "f32le", decoded).stderr:
        raise ValueError(f"{source.name} at {bitrate} by {side} does not decode cleanly: {errors.strip()[-300:]}")
    return stream, decoded


def problem(args, source, bitrate, folder):
    """Return what is wrong with our stream, or nothing."""
    try:
        stream, decoded = coded(args, records.OURS, source, bitrate, folder)
    except ValueError as e:
        return str(e)
    more = (decoded.stat().st_size - source.path.stat().st_size) // FRAME - PRIMING
    stream.unlink()
    decoded.unlink()
    # The last packet is filled up with silence.
    return "" if 0 <= more < 1024 else f"{source.name} at {bitrate} decodes to {more} samples more than the input"


def check(args, found, folder):
    jobs = [(source, bitrate) for source in found for bitrate in args.bitrate]
    with ThreadPoolExecutor(args.jobs) as pool:
        bad = [text for text in pool.map(lambda job: problem(args, *job, folder), jobs) if text]
    print("\n".join([*bad, f"{len(bad)} of {len(jobs)} streams are wrong"]), flush=True)
    return not bad


def run_wmedia(args, source, seconds):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(ours(args, source, SPEED_BITRATE), log)
        log.seek(0)
        spent = re.search(r"^seconds=(\S+)", log.read(), re.M)
    return {"realtime": seconds / float(spent[1]), "cpu": cpu * 1000 / seconds, "memory": memory}


def run_ffmpeg(args, source, seconds):
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        _, cpu, memory = process.timed(theirs(args, source, SPEED_BITRATE, "-benchmark", "-f", "null", "-"), log)
        log.seek(0)
        # Like the time of our driver, this leaves out starting the process.
        spent = re.search(r"\brtime=([0-9.]+)", log.read())
    return {"realtime": seconds / float(spent[1]), "cpu": cpu * 1000 / seconds, "memory": memory}


SIDES = {records.OURS: run_wmedia, "ffmpeg": run_ffmpeg}


def speed(args, folder):
    version = records.versions(args.save)
    found = clips(args)
    if not check(args, found, folder):
        raise ValueError("a wrong encoder has no speed")
    data = b"".join(source.path.read_bytes() for source in found)
    sha = hashlib.sha256(data).hexdigest()
    runs = []
    for count in (1, REPEAT):
        path = folder / f"{count}.f32"
        with path.open("wb") as file:
            for _ in range(count):
                file.write(data)
        runs.append((path, len(data) * count / FRAME / RATE))
    cpu = cpu_load.host()

    def side(measure):
        return lambda: [cpu_load.alone(cpu, lambda r=r: measure(args, *r)) for r in runs]
    samples = records.alternate({name: side(measure) for name, measure in SIDES.items()}, args.rounds)
    rows = []
    for name, taken in samples.items():
        short, long = map(records.middle, zip(*taken, strict=True))
        # The time to start weighs more for the faster program.
        result = records.difference(short, long, [seconds for _, seconds in runs], speed="realtime")
        rows += RECORDS.rows(args, version, result, encoder=name, input_id=SPEED, input_sha256=sha,
                             bitrate=str(SPEED_BITRATE))
    if args.save:
        RECORDS.append(args.results, rows)
    print(speed_table(rows))
    return True


def speed_table(rows):
    lines = ["| Input | Target | Times real time, wmedia / FFmpeg | Ratio | CPU ms per second of sound | Memory MiB |",
             "|---|---:|---:|---:|---:|---:|"]
    for key, (own, other) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        lines.append(f"| {point['input_id']} | {int(point['bitrate']) // 1000} "
                     f"| {own['realtime']:.0f} / {other['realtime']:.0f} | {own['realtime'] / other['realtime']:.0%} "
                     f"| {own['cpu']:.1f} / {other['cpu']:.1f} | {own['memory']:.0f} / {other['memory']:.0f} |")
    return "\n".join(lines)


def noise(args, side, source, bitrate, folder):
    """What the ear model hears of the coding noise."""
    stream, decoded = coded(args, side, source, bitrate, folder)
    line = run(args.ear, source.path, RATE, 2, decoded).stdout.splitlines()[1]
    # The path can contain commas.
    delay, *values = line.rsplit(",", len(NOISE) + 1)[1:]
    if side == records.OURS and int(delay) != PRIMING:
        raise ValueError(f"{source.name} at {bitrate} comes {delay} samples late instead of {PRIMING}")
    kbps = stream.stat().st_size * 8 / source.seconds / 1000
    stream.unlink()
    decoded.unlink()
    return {"kbps": kbps, **dict(zip(NOISE, map(float, values), strict=True))}


def quality(args, found, folder):
    version = records.versions(args.save)
    jobs = [(side, source, bitrate) for bitrate in args.bitrate for source in found for side in SIDES]
    rows = []
    args.rounds = 1
    with ThreadPoolExecutor(args.jobs) as pool:
        for (side, source, bitrate), result in zip(jobs, pool.map(lambda job: noise(args, *job, folder), jobs), strict=True):
            rows += RECORDS.rows(args, version, result, encoder=side, input_id=source.name, input_sha256=source.sha,
                                 bitrate=str(bitrate))
    if args.save:
        RECORDS.append(args.results, rows)
    print(noise_table(rows))
    if args.csv:
        with args.csv.open("w", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, RECORDS.fields, lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    return True


def noise_table(rows):
    """Means over the inputs, then the usual frame of each."""
    points = defaultdict(list)
    for key, sides in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        points[int(point["bitrate"])].append((point["input_id"], *sides))
    lines = ["| Target | Encoder | kbit/s | Total | Typical | Worst 5% | Disturbed | Transients | Transients, worst 5% |",
             "|---:|---|---:|---:|---:|---:|---:|---:|---:|"]
    for bitrate, inputs_ in sorted(points.items()):
        for name, i in (("wmedia", 1), ("FFmpeg", 2)):
            average = {k: mean(p[i][k] for p in inputs_) for k in ("kbps", *NOISE)}
            cells = " | ".join(f"{average[k]:.1f}%" if unit == "%" else f"{average[k]:.2f}" for k, unit in NOISE.items())
            lines.append(f"| {bitrate // 1000} | {name} | {average['kbps']:.1f} | {cells} |")
    names = sorted({name for values in points.values() for name, *_ in values})
    lines += ["", "| Typical, wmedia / FFmpeg | " + " | ".join(str(b // 1000) for b in sorted(points)) + " |",
              "|---|" + "---:|" * len(points)]
    for name in names:
        cells = [next((f"{a['typical']:.1f} / {b['typical']:.1f}" for n, a, b in points[bitrate] if n == name), "–")
                 for bitrate in sorted(points)]
        lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def noisier(before, after, describe):
    """Inputs with more noise than in the record before."""
    for key in after.keys() & before.keys():
        commit, (old, _) = before[key]
        new = after[key][0]
        for metric in (m for m, unit in NOISE.items() if unit == "dB"):
            # Nothing beyond the two digits that the ear model prints.
            if round(new[metric] - old[metric], 2) > WORSE:
                yield f"{describe(RECORDS.names(key))}: {metric} rose from {old[metric]} dB at {commit} to {new[metric]} dB"


def report(args):
    """The last records of speed and quality."""
    machine = args.machine or process.machine()
    rows = [row for row in RECORDS.read(args.results) if row["machine"] == machine]
    if not rows:
        raise ValueError("no records of this machine")
    ok = True
    for title, table, wanted, rest in (
            ("Speed", speed_table, lambda row: row["input_id"] == SPEED, {}),
            ("Noise-to-mask ratios in dB, lower is better", noise_table, lambda row: row["input_id"] != SPEED,
             {"changes": noisier, "limit": f"values more than {WORSE} dB higher"})):
        if any(map(wanted, rows)):
            print(f"## {title}\n")
            ok &= RECORDS.report(args.results, args.machine, wanted, table, "{input_id} at {bitrate}".format_map, **rest)
            print()
    return ok


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "speed", "quality", "report"))
    parser.add_argument("--input", action="append", default=[], help="check and quality: only this clip. Repeatable")
    parser.add_argument("--file", type=Path, action="append", default=[],
                        help="check and quality: the first 30 seconds of any file instead of the clips. Repeatable")
    parser.add_argument("--bitrate", type=int, action="append", help="check and quality: repeatable, default 96, 128, 192k")
    parser.add_argument("--encoder", default="aac", help="another AAC encoder of FFmpeg, such as aac_mf")
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--bin", type=Path, default=executable("wmedia_bench"), help="release build")
    parser.add_argument("--ear", type=Path, default=executable("examples/audio_quality"), help="release build")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--save", action="store_true", help="speed and quality: append to the results")
    parser.add_argument("--csv", type=Path, help="quality: write all values to this file")
    parser.add_argument("--results", type=Path, default=RESULTS)
    parser.add_argument("--machine", help="report: name of the processor if not this one")
    args = parser.parse_args()
    args.root = args.root.expanduser()
    args.bitrate = args.bitrate or list(BITRATES)
    if args.save and (args.file or args.encoder != "aac"):
        parser.error("only the clips next to FFmpeg's own encoder have records")
    if args.action == "speed" and (args.file or args.input):
        parser.error("speed always takes all clips")
    if min(args.rounds, args.jobs) < 1:
        parser.error("--rounds and --jobs must be positive")
    try:
        with tempfile.TemporaryDirectory() as name:
            folder = Path(name)
            if args.action == "report":
                ok = report(args)
            elif args.action == "speed":
                ok = speed(args, folder)
            else:
                ok = {"check": check, "quality": quality}[args.action](args, inputs(args, folder), folder)
    except subprocess.CalledProcessError as e:
        sys.exit(f"{e}\n{e.stderr or ''}")
    except (OSError, ValueError, cpu_load.BusyHost) as e:
        sys.exit(str(e))
    sys.exit(not ok)


if __name__ == "__main__":
    main()
