"""Check opening, seeking and reading of media files, time them and follow the results. See the bench README."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import sys
import tempfile

import _common  # noqa: F401
import cpu_load
import driver
import mux
import process
import records
import selection
import streams

RESULTS = records.BENCH / "research/demux/results.csv"
UNITS = {"fps": "1/s", "memory": "MiB", "memory_seek": "MiB",
         **{f"{step}{part}": unit for step in ("open", "scan", "seek") for part, unit in
            (("", "ms"), ("_reads", "1"), ("_bytes", "KiB"))}}
RECORDS = records.Records("demuxer", ("demuxer", "version", "container", "stream_id", "stream_sha256", "seconds", "tracks"),
                          ("container", "stream_id", "stream_sha256", "seconds", "tracks"), UNITS)
# Our own muxer writes the first three, FFmpeg the others from our MP4.
OWN = ("mp4", "fmp4", "flv")
FFMPEG = {"mkv": "matroska", "ts": "mpegts"}
# FFprobe prints microseconds. Sound in TS has a clock of 90 kHz. FLV and
# Matroska have milliseconds, from which we restore the time of the samples.
TOLERANCE = {"ts": 3e-5, "flv": 0.00101, "mkv": 0.00101}
SEEKS = 200
SLOWER, MORE_MEMORY, MORE_READS = 0.9, 1.05, 1.005


def make(args, row, container, sound, seconds, path):
    """A file with whole repetitions of the stream."""
    repeat = max(1, seconds * mux.FPS // int(row["frames"]))
    own = path if container in OWN else path.with_name(path.name + ".mp4")
    try:
        mux.run(args.bin, "mux", container if container in OWN else "mp4", streams.stream_path(row, args.root), "--audio", sound,
                "--tracks", args.tracks, "--fps", mux.FPS, "--repeat", repeat, "--output", own)
        if own != path:
            mux.run("ffmpeg", "-v", "error", "-nostdin", "-y", "-i", own, "-map", "0", "-c", "copy", "-f", FFMPEG[container], path)
    finally:
        if own != path:
            own.unlink(missing_ok=True)
    return repeat * int(row["frames"])


def logged(text, reference):
    """The packets in the log of our driver and in FFprobe's list, with only the times that both have."""
    ours, theirs = {}, {}
    for line in text.splitlines():
        track, pts, dts, key = line.split(",")
        packets = ours.setdefault(int(track), [])
        there = reference.get(int(track), [])
        packets.append((float(pts), float(dts or pts), key == "1"))
        if len(packets) <= len(there):
            other = there[len(packets) - 1]
            # A container without decoding times only has those that FFmpeg makes up.
            theirs.setdefault(int(track), []).append(other if dts else (other[0], other[0], other[2]))
    for track, packets in reference.items():
        # What we did not deliver.
        theirs.setdefault(track, []).extend(packets[len(ours.get(track, [])):])
    return ours, theirs


def problem(args, row, container, sound, folder):
    """Read a short file next to FFprobe, and seek in it. Return what is wrong, or nothing."""
    path = folder / f"{row['stream_id']}.check.{container}"
    log = path.with_name(path.name + ".log")
    try:
        frames = make(args, row, container, sound, 20, path)
        result = process.values(mux.run(args.bin, "demux", path, "--seeks", SEEKS, "--read", "--log", log).stderr)
        if int(result["frames"]) != frames:
            return f"{result['frames']} pictures instead of {frames}"
        ours, theirs = logged(log.read_text(), mux.packets(path))
        return mux.difference(theirs, ours, TOLERANCE.get(container, 2e-6))
    except ValueError as e:
        return str(e)
    finally:
        for file in (path, log):
            file.unlink(missing_ok=True)


def check(args, rows, sound, folder):
    with ThreadPoolExecutor(max(1, process.available_cpus() // 4)) as pool:
        found = list(pool.map(lambda row: problem(args, row, args.container, sound, folder), rows.values()))
    bad = [f"{name} in {args.container}: {text}" for name, text in zip(rows, found, strict=True) if text]
    print("\n".join([*bad, f"{len(bad)} of {len(found)} files are read wrong"]), flush=True)
    return not bad


def driver_run(args, path, *options):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, _, memory = process.timed([args.bin, "demux", path, *options], log)
        log.seek(0)
        return process.values(log.read()), memory


def run_wmedia(args, path, frames):
    """One process opens and seeks, another one opens and reads everything."""
    seek, memory_seek = driver_run(args, path, "--seeks", SEEKS)
    read, memory = driver_run(args, path, "--read")
    if int(read["frames"]) != frames:
        raise ValueError(f"{read['frames']} pictures instead of {frames}")
    values = {"fps": frames / float(read["read"]) * 1000, "memory": memory, "memory_seek": memory_seek}
    for step in ("open", "scan", "seek"):
        if step in seek:
            values |= {step: float(seek[step]), f"{step}_reads": float(seek[f"{step}_reads"]),
                       f"{step}_bytes": float(seek[f"{step}_bytes"]) / 1024}
    return values


def run_ffmpeg(path, frames):
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-benchmark", "-i", path, "-map", "0", "-c", "copy", "-f", "null",
           "-y", os.devnull]
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        _, _, memory = process.timed(cmd, log)
        log.seek(0)
        text = log.read()
    seconds, counted = re.search(r"\brtime=([0-9.]+)", text), re.findall(r"\bframe=\s*(\d+)", text)
    if not seconds or not counted or int(counted[-1]) != frames:
        raise ValueError(f"unexpected output of FFmpeg: {text.strip()[-300:]}")
    return {"fps": frames / float(seconds[1]), "memory": memory}


def measure(args, version, row, sound, folder):
    """The rows of one stream."""
    path = folder / f"{row['stream_id']}.{args.container}"
    try:
        frames = make(args, row, args.container, sound, args.seconds, path)
        cpu = cpu_load.host()
        protocol = f"demux/{mux.FPS}Hz/frames={frames}/bytes={path.stat().st_size}/tracks={args.tracks}/seeks={SEEKS}"
        sides = {records.OURS: lambda: run_wmedia(args, path, frames), "ffmpeg": lambda: run_ffmpeg(path, frames)}
        samples = records.alternate({name: lambda run=run: cpu_load.alone(cpu, run) for name, run in sides.items()}, args.rounds)
    finally:
        path.unlink(missing_ok=True)
    rows = []
    for name, runs in samples.items():
        rows += RECORDS.rows(args, version, records.middle(runs), protocol=protocol, demuxer=name, container=args.container,
                             stream_id=row["stream_id"], stream_sha256=row["stream_sha256"], seconds=str(args.seconds),
                             tracks=str(args.tracks))
    return rows


def speed(args, rows, sound, folder):
    version = records.versions(args)
    if not check(args, rows, sound, folder):
        raise ValueError("a wrong reader has no speed")
    measured = []
    for name, row in rows.items():
        point = measure(args, version, row, sound, folder)
        measured += point
        print(f"{name} in {args.container}", file=sys.stderr, flush=True)
        # What is done stays if another program disturbs the rest.
        if args.save:
            RECORDS.append(args.results, point)
    print(table(measured))
    return True


def table(rows):
    """Markdown with our value and, for reading everything, FFmpeg's."""
    lines = ["| Container | Stream | Length | Sound tracks | Open ms / reads / KiB | Scan ms / reads / KiB "
             "| One seek ms / reads / KiB | Reading, microseconds per frame, wmedia / FFmpeg "
             "| Peak memory MiB, seeking / reading / FFmpeg |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|"]
    for key, (ours, other) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        steps = (f"{ours[step]:.2f} / {ours[f'{step}_reads']:.4g} / {ours[f'{step}_bytes']:.0f}" if step in ours else "–"
                 for step in ("open", "scan", "seek"))
        lines.append(f"| {point['container']} | {point['stream_id']} | {int(point['seconds']) // 60} min | {point['tracks']} "
                     f"| {' | '.join(steps)} | {1e6 / ours['fps']:.1f} / {1e6 / other['fps']:.1f} "
                     f"| {ours['memory_seek']:.0f} / {ours['memory']:.0f} / {other['memory']:.0f} |")
    return "\n".join(lines)


def worse(before, after, describe):
    """Points that need more of anything than in our record before."""
    for key in after.keys() & before.keys():
        commit, (old, _) = before[key]
        new, name = after[key][0], describe(RECORDS.names(key))
        if new["fps"] < old["fps"] * SLOWER:
            yield f"{name}: {1e6 / new['fps']:.1f} instead of {1e6 / old['fps']:.1f} us per frame at {commit}"
        for metric, unit in UNITS.items():
            limit = MORE_MEMORY if metric.startswith("memory") else MORE_READS
            # The times of the short steps are too uneven for a limit. Their reads are always the same.
            if unit != "ms" and metric != "fps" and metric in new and new[metric] > old.get(metric, 0) * limit:
                yield f"{name}: {metric} rose from {old.get(metric, 0):g} at {commit} to {new[metric]:g} {unit}"


def describe(point):
    tracks = int(point["tracks"])
    return f"{point['stream_id']} in {point['container']}" + (f" with {tracks} sound tracks" if tracks > 1 else "")


def report(args, rows):
    def wanted(row):
        return (row["container"] == args.container and (rows is None or row["stream_id"] in rows)
                and (args.seconds is None or int(row["seconds"]) == args.seconds)
                and (args.tracks is None or int(row["tracks"]) == args.tracks))

    return RECORDS.report(args.results, args.machine, wanted, table, describe, worse,
                          "changes of over 10% in reading time, 5% in memory or 0.5% in reads for the worse")


def perform(args):
    if args.action == "report":
        return report(args, selection.stream_filter(args))
    if args.seconds is None:
        args.seconds = 600
    if args.seconds < 60:
        raise ValueError("--seconds must be at least 60")
    if args.tracks is None:
        args.tracks = 1
    if args.tracks < 1 or (args.container == "flv" and args.tracks > 1):
        raise ValueError("--tracks must be at least 1, and FLV has only one")
    rows = selection.checked_streams(args)
    with tempfile.TemporaryDirectory(dir=args.temp) as name:
        folder = Path(name)
        return {"check": check, "speed": speed}[args.action](args, rows, mux.make_sound(args, folder), folder)


def main(argv, prog, container):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, encoded=True)
    parser.set_defaults(container=container)
    parser.add_argument("--seconds", type=int, help="length of the file for speed in seconds, default 600. report shows all")
    parser.add_argument("--tracks", type=int, help="sound tracks, default 1. report shows all")
    parser.add_argument("--temp", type=Path, help="folder for the file, which can have some GB")
    driver.run(parser, RESULTS, perform, argv)
