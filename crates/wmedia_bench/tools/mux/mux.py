"""Check the MP4, FLV and MPEG-TS writers, time them next to FFmpeg and follow the results. See the bench README."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
import cpu_load
import driver
import selection
import process
import records
import streams

RESULTS = records.BENCH / "research/mux/results.csv"
# `memory` is the peak of the whole run, `memory_recording` that before the end of the file is made.
UNITS = {"fps": "1/s", "memory": "MiB", "memory_recording": "MiB", "finish": "ms", "overhead": "bytes/frame",
         "journal": "bytes/frame"}
RECORDS = records.Records("muxer", ("muxer", "version", "container", "stream_id", "stream_sha256", "seconds", "tracks", "index"),
                          ("container", "stream_id", "stream_sha256", "seconds", "tracks", "index"), UNITS,
                          added=("tracks", "index"))
FPS = 60
RATE = 48_000
# What FFmpeg calls the same layout. Our fragmented MP4 also has a fragment for each packet.
CONTAINERS = {"fmp4": ["-f", "mp4", "-movflags", "+frag_every_frame+empty_moov+default_base_moof"],
              "mp4": ["-f", "mp4"], "flv": ["-f", "flv"], "ts": ["-f", "mpegts"]}
# How far a time may be off. FLV has milliseconds, MPEG-TS 90 kHz, and FFprobe prints microseconds.
TOLERANCE = {"fmp4": 2e-6, "mp4": 2e-6, "flv": 0.00101, "ts": 1.4e-5}
HOUR = 3600
# Worse than our last record. The speed depends on what else the machine does, the rest hardly.
SLOWER, MORE_MEMORY, MORE_BYTES = 0.9, 1.05, 1.005


def run(*args):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if done.returncode:
        raise ValueError(f"{Path(args[0]).name} failed: {done.stderr.strip()[-300:]}")
    return done


def nal_units(data, container):
    """The NAL units of an Annex B stream without parameter sets, which a container keeps apart. MPEG-TS needs delimiters."""
    skip = (7, 8, 9) if container == "ts" else (7, 8)
    units = (unit.rstrip(b"\0") for unit in data.split(b"\0\0\1"))
    return [unit for unit in units if unit and unit[0] & 31 not in skip]


def adts_packets(data):
    """The packets of an ADTS stream without their headers."""
    found, at = [], 0
    while at < len(data):
        size = (data[at + 3] & 3) << 11 | data[at + 4] << 3 | data[at + 5] >> 5
        if data[at] != 0xff or size < 7:
            raise ValueError("broken ADTS stream")
        found.append(data[at + 7:at + size])
        at += size
    return found


def packets(path):
    """Seconds and keyframe flag of each packet as FFmpeg reads them, by track. The first is the video."""
    text = run("ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts_time,dts_time,flags", "-of", "csv=p=0",
               path).stdout
    found = defaultdict(list)
    for line in text.splitlines():
        track, pts, dts, flags = line.split(",")[:4]
        # Some pictures in Matroska have no decoding time.
        found[int(track)].append((float(pts), float(pts if dts == "N/A" else dts), "K" in flags))
    return found


def expected(log):
    """The same from the log of our driver, and which packets of the sound are in each track."""
    found, sound = defaultdict(list), defaultdict(list)
    for line in log.splitlines():
        kind, *numbers = line.split(",")
        numbers = list(map(int, numbers))
        if kind == "video":
            pts, dts, key = numbers
            found[0].append((pts / FPS, dts / FPS, key == 1))
        else:
            pts, track = numbers
            found[track + 1].append((pts / RATE, pts / RATE, True))
            sound[track].append(pts // 1024)
    return found, sound


def difference(wanted, found, tolerance):
    """The first packet that differs, in words."""
    # A container may start its clock anywhere, but at the same place for picture and sound.
    offset = found[0][0][1] - wanted[0][0][1] if found.get(0) else 0
    if extra := found.keys() - wanted.keys():
        return f"unexpected tracks {sorted(extra)}"
    for track, packets_ in wanted.items():
        kind, there = f"track {track}" if track else "video", found.get(track, [])
        if len(packets_) != len(there):
            return f"{len(there)} {kind} packets instead of {len(packets_)}"
        for i, (a, b) in enumerate(zip(packets_, there, strict=True)):
            if any(abs(x + offset - y) > tolerance for x, y in zip(a[:2], b[:2], strict=True)) or a[2] != b[2]:
                return f"{kind} packet {i} is {b} instead of {a}, {offset:.6f} s later"
    return ""


def journal(args, path):
    """Options for a journal at this path."""
    return ["--journal", path, "--index", args.journal] if args.journal else []


def problem(args, row, container, sound, folder):
    """Record once and read it back. Return what is wrong, or nothing."""
    source = streams.stream_path(row, args.root)
    base = folder / f"{row['stream_id']}.{container}"
    path, log, video, notes = (base.with_name(base.name + end) for end in (".out", ".log", ".h264", ".journal"))
    audio = [base.with_name(f"{base.name}.{n}.aac") for n in range(args.tracks)]
    try:
        result = process.values(run(args.bin, "mux", container, source, "--audio", sound, "--tracks", args.tracks,
                                    "--fps", FPS, "--output", path, "--log", log, *journal(args, notes)).stderr)
        if path.stat().st_size != int(result["bytes"]):
            return "the file has another size than reported"
        wanted, heard = expected(log.read_text())
        if len(wanted[0]) != int(row["frames"]) or len(heard) != args.tracks:
            return "packets are missing"
        if text := difference(wanted, packets(path), TOLERANCE[container]):
            return text
        sounds = [a for n, file in enumerate(audio) for a in ("-map", f"0:a:{n}", "-c", "copy", "-f", "adts", file)]
        if errors := run("ffmpeg", "-v", "error", "-nostdin", "-y", "-i", path, "-map", "0:v", "-c", "copy", "-f", "h264",
                         video, *sounds).stderr:
            return errors.strip()[-300:]
        if nal_units(video.read_bytes(), container) != nal_units(source.read_bytes(), container):
            return "the pictures changed"
        given = adts_packets(sound.read_bytes())
        for n, file in enumerate(audio):
            if adts_packets(file.read_bytes()) != [given[i % len(given)] for i in heard[n]]:
                return f"the sound of track {n + 1} changed"
        return ""
    except ValueError as e:
        return str(e)
    finally:
        for file in (path, log, video, notes, *audio):
            file.unlink(missing_ok=True)


def make_sound(args, folder):
    """AAC from a sweep of tones, so that nobody needs a clip with sound."""
    pcm, sound = folder / "sound.f32", folder / "sound.aac"
    run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"aevalsrc=0.3*sin(400*t*t)|0.3*sin(300*t*t):s={RATE}:d=8",
        "-f", "f32le", pcm)
    run(args.bin, "enc", "aac", "run", pcm, "--bitrate", 128_000, "--output", sound)
    return sound


def check(args, rows, sound, folder):
    jobs = [(row, args.container) for row in rows.values()]
    with ThreadPoolExecutor(max(1, process.available_cpus() // 4)) as pool:
        found = pool.map(lambda job: problem(args, *job, sound, folder), jobs)
        bad = [f"{row['stream_id']} in {container}: {text}" for (row, container), text in zip(jobs, found, strict=True) if text]
    print("\n".join([*bad, f"{len(bad)} of {len(jobs)} recordings are wrong"]), flush=True)
    return not bad


def run_wmedia(args, row, container, sound, repeat, folder):
    cmd = [args.bin, "mux", container, streams.stream_path(row, args.root), "--audio", sound, "--tracks", args.tracks,
           "--fps", FPS, "--repeat", repeat, *journal(args, folder / "speed.journal")]
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, _, recording = process.timed([*cmd, "--abandon"], log)
        log.seek(0)
        log.truncate()
        _, _, memory = process.timed(cmd, log)
        log.seek(0)
        result = process.values(log.read())
    frames = int(result["frames"])
    return {"fps": frames / float(result["seconds"]), "memory": memory, "memory_recording": recording,
            "finish": float(result["finish"]) * 1000,
            "overhead": (int(result["bytes"]) - int(result["payload"])) / frames,
            **({"journal": int(result["journal"]) / frames} if args.journal else {})}


def run_ffmpeg(args, source, container, repeat, frames):
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-benchmark", "-stream_loop", repeat - 1, "-i", source,
           "-map", "0", "-c", "copy", *CONTAINERS[container], "-y", os.devnull]
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        _, _, memory = process.timed(cmd, log)
        log.seek(0)
        text = log.read()
    # Like the time of our driver, this leaves out starting the process.
    seconds, counted = re.search(r"\brtime=([0-9.]+)", text), re.findall(r"\bframe=\s*(\d+)", text)
    if not seconds or not counted or int(counted[-1]) != frames:
        raise ValueError(f"unexpected output of FFmpeg: {text.strip()[-300:]}")
    return {"fps": frames / float(seconds[1]), "memory": memory}


def measure(args, version, row, container, sound, folder):
    """The rows of one stream in one container."""
    repeat = max(1, args.seconds * FPS // int(row["frames"]))
    source = folder / f"{row['stream_id']}.mp4"
    if not source.exists():
        run(args.bin, "mux", "mp4", streams.stream_path(row, args.root), "--audio", sound, "--tracks", args.tracks,
            "--fps", FPS, "--output", source)
    cpu, frames = cpu_load.host(), repeat * int(row["frames"])
    protocol = f"mux/{FPS}Hz/frames={frames}/audio={corpus.digest(sound)}/tracks={args.tracks}"
    if args.journal:
        protocol += f"/journal={args.journal}/1s"
    sides = {records.OURS: lambda: run_wmedia(args, row, container, sound, repeat, folder),
             "ffmpeg": lambda: run_ffmpeg(args, source, container, repeat, frames)}
    samples = records.alternate({name: lambda run=run: cpu_load.alone(cpu, run) for name, run in sides.items()}, args.rounds)
    rows = []
    for name, runs in samples.items():
        rows += RECORDS.rows(args, version, records.middle(runs), protocol=protocol, muxer=name, container=container,
                             stream_id=row["stream_id"], stream_sha256=row["stream_sha256"], seconds=str(args.seconds),
                             tracks=str(args.tracks), index=args.journal or "")
    return rows


def speed(args, rows, sound, folder):
    version = records.versions(args)
    if not check(args, rows, sound, folder):
        raise ValueError("a wrong recording has no speed")
    measured = []
    for name, row in rows.items():
        container = args.container
        point = measure(args, version, row, container, sound, folder)
        measured += point
        print(f"{name} in {container}", file=sys.stderr, flush=True)
        # What is done stays if another program disturbs the rest.
        if args.save:
            RECORDS.append(args.results, point)
    print(table(measured))
    return True


def table(rows):
    """Markdown with our value and FFmpeg's."""
    lines = ["| Container | Stream | Recording | Sound tracks | Microseconds per frame, wmedia / FFmpeg "
             "| Peak memory MiB, recording / with finish / FFmpeg | Finish ms | Bytes per frame beside the data "
             "| Index with a journal | Journal bytes per frame |",
             "|---|---|---:|---:|---:|---:|---:|---:|---|---:|"]
    for key, (ours, other) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        # Archived records have one track and only the peak of the whole run.
        recording, finish = (f"{ours[k]:.0f}" if k in ours else "–" for k in ("memory_recording", "finish"))
        lines.append(f"| {point['container']} | {point['stream_id']} | {int(point['seconds']) // 60} min "
                     f"| {point['tracks'] or 1} | {1e6 / ours['fps']:.1f} / {1e6 / other['fps']:.1f} "
                     f"| {recording} / {ours['memory']:.0f} / {other['memory']:.0f} | {finish} | {ours['overhead']:.0f} "
                     f"| {point['index'] or '–'} | {format(ours['journal'], '.1f') if 'journal' in ours else '–'} |")
    return "\n".join(lines)


def worse(before, after, describe):
    """Points that need more of anything than in our record before."""
    for key in after.keys() & before.keys():
        commit, (old, _) = before[key]
        new, name = after[key][0], describe(RECORDS.names(key))
        if new["fps"] < old["fps"] * SLOWER:
            yield f"{name}: {1e6 / new['fps']:.1f} instead of {1e6 / old['fps']:.1f} us per frame at {commit}"
        for metric, limit in (("memory", MORE_MEMORY), ("memory_recording", MORE_MEMORY), ("overhead", MORE_BYTES),
                              ("journal", MORE_BYTES)):
            if metric in old and new[metric] > old[metric] * limit:
                yield f"{name}: {metric} rose from {old[metric]} at {commit} to {new[metric]} {UNITS[metric]}"


def describe(point):
    tracks = int(point["tracks"] or 1)
    return (f"{point['stream_id']} in {point['container']}" + (f" with {tracks} sound tracks" if tracks > 1 else "")
            + (f", journal {point['index']}" if point["index"] else ""))


def report(args, rows):
    def wanted(row):
        return (row["container"] == args.container and (rows is None or row["stream_id"] in rows)
                and (args.seconds is None or int(row["seconds"]) == args.seconds)
                and (args.tracks is None or int(row.get("tracks") or 1) == args.tracks)
                and (args.journal is None or row.get("index") == args.journal))

    return RECORDS.report(args.results, args.machine, wanted, table,
                          describe, worse,
                          "changes of over 10% in time, 5% in memory or 0.5% in size for the worse")


def perform(args):
    if args.action == "report":
        return report(args, selection.stream_filter(args))
    if args.seconds is None:
        args.seconds = HOUR
    if args.seconds < 60:
        raise ValueError("--seconds must be at least 60")
    if args.tracks is None:
        args.tracks = 1
    if args.tracks < 1 or (args.container in ("flv", "ts") and args.tracks > 1):
        raise ValueError("--tracks must be at least 1, and we write only one to FLV and MPEG-TS")
    if args.journal and args.container != "mp4":
        raise ValueError("--journal needs flat MP4")
    rows = selection.checked_streams(args)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        return {"check": check, "speed": speed}[args.action](args, rows, make_sound(args, folder), folder)


def main(argv, prog, container):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, encoded=True)
    parser.set_defaults(container=container)
    parser.add_argument("--seconds", type=int, help="speed recording length in seconds, default 3600")
    parser.add_argument("--tracks", type=int, help="sound tracks, default 1. report shows all")
    parser.add_argument("--journal", choices=("keep", "release"),
                        help="write a journal and keep the index in memory or only there. report shows all")
    driver.run(parser, RESULTS, perform, argv)
