"""Check sound decoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import math
from pathlib import Path
import re
from statistics import geometric_mean
import subprocess
import tempfile

import _common  # noqa: F401
import cpu_load
import driver
import ogg
import process
import records
import selection
import streams
import threads

RESULTS = records.BENCH / "research/audio/dec/results.csv"
UNITS = {"realtime": "s/s", "cpu": "ms/s", "memory": "MiB"}
RECORDS = records.Records("decoder", ("decoder", "version", "stream_id", "stream_sha256"),
                          ("stream_id", "stream_sha256"), UNITS, speed="realtime")
RATE = 48_000
# FFmpeg's decoder that we compare with.
REFERENCE = {"opus": "libopus"}
# Seconds of sound. The decoder runs for about a second.
LONG = 300
# Steps of 16 bits by which a sample may differ from the right one, by channels. The right output for mono is
# the average of two rounded sides.
LIMITS = {1: 2, 2: 1}


def wmedia(args, command, *rest):
    return list(map(str, [args.bin, "dec", args.format, command, *rest]))


def problem(args, row, channels):
    """Decode once and compare all samples. Return what is wrong, or nothing."""
    done = subprocess.run(wmedia(args, "compare", streams.stream_path(row, args.root),
                                 streams.output_paths(row, args.root)[channels][0], "--channels", channels),
                          capture_output=True, text=True)
    if done.returncode:
        return f"failed: {done.stderr.strip()[-300:]}"
    result = process.values(done.stderr)
    if result["samples"] != row["frames"]:
        return f"gives {result['samples']} samples instead of {row['frames']}"
    if not float(result["largest"]) <= LIMITS[channels]:
        return f"differs by up to {result['largest']} steps of 16 bits, SNR {result['snr_db']} dB"
    return ""


def check(args, rows):
    jobs = [(row, channels) for row in rows.values() for channels in (1, 2)]
    with ThreadPoolExecutor(max(1, process.available_cpus() // 2)) as pool:
        found = list(pool.map(lambda job: problem(args, *job), jobs))
    for (row, channels), text in zip(jobs, found, strict=True):
        if text:
            print(f"{row['stream_id']} with {channels} channels {text}")
    bad = sum(map(bool, found))
    print(f"{len(rows)} streams, {bad} of {len(jobs)} runs failed", flush=True)
    return not bad


def run_wmedia(args, stream, seconds):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(wmedia(args, "run", stream), log)
        log.seek(0)
        result = process.values(log.read())
    if int(result["samples"]) != round(seconds * RATE):
        raise ValueError(f"wmedia returned {result['samples']} samples")
    return {"realtime": seconds / float(result["codec_seconds"]), "cpu": cpu * 1000 / seconds, "memory": memory}


def run_ffmpeg(args, stream, seconds):
    codec = REFERENCE[args.format]
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-stats", "-threads", 1, "-c:a", codec, "-i", stream.with_suffix(".ogg"),
           "-c:a", "pcm_f32le", "-f", "null", "-"]
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        spent, cpu, memory = threads.timed(cmd, log, f"dec0:0:{codec}")
        log.seek(0)
        times = re.findall(r"\btime=(\d+):(\d+):([0-9.]+)", log.read())
    hours, minutes, rest = map(float, times[-1]) if times else (0, 0, 0)
    if abs(hours * 3600 + minutes * 60 + rest - seconds) > 0.1:
        raise ValueError(f"FFmpeg did not decode {seconds:.1f} seconds")
    return {"realtime": seconds / spent, "cpu": cpu * 1000 / seconds, "memory": memory}


SIDES = {records.OURS: run_wmedia, "ffmpeg": run_ffmpeg}


def speed(args, rows):
    version = records.versions(args)
    threads.clock()  # Fails early where a thread cannot be timed.
    if not check(args, rows):
        raise ValueError("a wrong decoder has no speed")
    cpu = cpu_load.host()
    measured = []
    for name, row in rows.items():
        count = math.ceil(LONG * RATE / int(row["frames"]))
        seconds = int(row["frames"]) * count / RATE
        with tempfile.TemporaryDirectory() as folder:
            stream = Path(folder) / "stream"
            data = streams.stream_path(row, args.root).read_bytes()
            stream.write_bytes(data * count)
            stream.with_suffix(".ogg").write_bytes(ogg.write(ogg.read_vector(data) * count))
            sides = {side: lambda run=run, stream=stream, seconds=seconds:
                     cpu_load.alone(cpu, lambda: run(args, stream, seconds)) for side, run in SIDES.items()}
            samples = records.alternate(sides, args.rounds)
        point = []
        for side, runs in samples.items():
            point += RECORDS.rows(args, version, records.middle(runs), decoder=side, stream_id=name,
                                  stream_sha256=row["stream_sha256"],
                                  protocol=f"{args.format}/{REFERENCE[args.format]}/stereo/{RATE}/x{count}")
        # What is done stays if another program disturbs the rest.
        if args.save:
            RECORDS.append(args.results, point)
        measured += point
    print(table(measured))
    return True


def table(rows):
    """Markdown with our value, FFmpeg's and the ratio of the speeds."""
    lines = ["| Stream | Times real time, wmedia / FFmpeg | Ratio | CPU ms per second of sound | Memory MiB |",
             "|---|---:|---:|---:|---:|"]
    ratios = []
    for key, (own, other) in RECORDS.points(rows).items():
        ratios.append(own["realtime"] / other["realtime"])
        lines.append(f"| {RECORDS.names(key)['stream_id']} | {own['realtime']:.0f} / {other['realtime']:.0f} "
                     f"| {ratios[-1]:.0%} | {own['cpu']:.1f} / {other['cpu']:.1f} "
                     f"| {own['memory']:.0f} / {other['memory']:.0f} |")
    return "\n".join(lines) + f"\n\nMean speed relative to FFmpeg: {geometric_mean(ratios):.0%}."


def report(args, rows):
    def wanted(row):
        return row["protocol"].split("/")[0] == args.format and (rows is None or row["stream_id"] in rows)
    return RECORDS.report(args.results, args.machine, wanted, table, "{stream_id}".format_map)


def perform(args):
    if args.action == "report":
        return report(args, selection.stream_filter(args, codec=args.format))
    return {"check": check, "speed": speed}[args.action](args, selection.checked_streams(args, codec=args.format))


def main(argv, prog, form):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, encoded=True)
    parser.set_defaults(format=form)
    driver.run(parser, RESULTS, perform, argv)
