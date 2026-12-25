"""Check the MP4 and FLV writers, time them next to FFmpeg and follow the results. See the bench README."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import cpu_load
import process
import records
import streams

RESULTS = records.BENCH / "research/mux/results.csv"
UNITS = {"fps": "1/s", "memory": "MiB", "overhead": "bytes/frame"}
RECORDS = records.Records("muxer", ("muxer", "version", "container", "stream_id", "stream_sha256", "seconds"),
                          ("container", "stream_id", "stream_sha256", "seconds"), UNITS)
FPS = 60
RATE = 48_000
# What FFmpeg calls the same layout. Our fragmented MP4 also has a fragment for each packet.
CONTAINERS = {"fmp4": ["-f", "mp4", "-movflags", "+frag_every_frame+empty_moov+default_base_moof"],
              "mp4": ["-f", "mp4"], "flv": ["-f", "flv"]}
# How far a time may be off. FLV has milliseconds and FFprobe prints microseconds.
TOLERANCE = {"fmp4": 2e-6, "mp4": 2e-6, "flv": 0.00101}
# Streams for `speed`, with and without B pictures.
STREAMS = ("bunny-60", "openarena-30")
HOUR = 3600
# Worse than our last record. The speed depends on what else the machine does, the rest hardly.
SLOWER, MORE_MEMORY, MORE_BYTES = 0.9, 1.05, 1.005


def binary():
    return Path("target/release/wmedia_bench" + (".exe" if os.name == "nt" else "")).resolve()


def run(*args):
    done = subprocess.run([str(a) for a in args], capture_output=True, text=True, encoding="utf-8", errors="replace")
    if done.returncode:
        raise ValueError(f"{Path(args[0]).name} failed: {done.stderr.strip()[-300:]}")
    return done


def values(text):
    """The key=value lines of the driver."""
    return dict(line.split("=", 1) for line in text.splitlines() if re.match(r"[a-z0-9_]+=", line))


def nal_units(data):
    """The NAL units of an Annex B stream without parameter sets, which a container keeps apart."""
    units = (unit.rstrip(b"\0") for unit in data.split(b"\0\0\1"))
    return [unit for unit in units if unit and unit[0] & 31 not in (7, 8)]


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
    """Seconds and keyframe flag of each packet as FFmpeg reads them, by kind."""
    text = run("ffprobe", "-v", "error", "-show_entries", "packet=codec_type,pts_time,dts_time,flags", "-of", "csv=p=0",
               path).stdout
    found = {"video": [], "audio": []}
    for line in text.splitlines():
        kind, pts, dts, flags = line.split(",")[:4]
        found[kind].append((float(pts), float(dts), "K" in flags))
    return found


def expected(log):
    """The same from the log of our driver, and which packets of the sound are there."""
    found, sound = {"video": [], "audio": []}, []
    for line in log.splitlines():
        kind, *numbers = line.split(",")
        if kind == "video":
            pts, dts, key = map(int, numbers)
            found[kind].append((pts / FPS, dts / FPS, key == 1))
        else:
            pts = int(numbers[0])
            found[kind].append((pts / RATE, pts / RATE, True))
            sound.append(pts // 1024)
    return found, sound


def difference(wanted, found, tolerance):
    """The first packet that differs, in words."""
    # A container may start its clock anywhere, but at the same place for picture and sound.
    offset = found["video"][0][1] - wanted["video"][0][1] if found["video"] else 0
    for kind, packets_ in wanted.items():
        if len(packets_) != len(found[kind]):
            return f"{len(found[kind])} {kind} packets instead of {len(packets_)}"
        for i, (a, b) in enumerate(zip(packets_, found[kind], strict=True)):
            if any(abs(x + offset - y) > tolerance for x, y in zip(a[:2], b[:2], strict=True)) or a[2] != b[2]:
                return f"{kind} packet {i} is {b} instead of {a}, {offset:.6f} s later"
    return ""


def problem(args, row, container, sound, folder):
    """Record once and read it back. Return what is wrong, or nothing."""
    source = streams.stream_path(row, args.root)
    base = folder / f"{row['stream_id']}.{container}"
    path, log, video, audio = (base.with_name(base.name + end) for end in (".out", ".log", ".h264", ".aac"))
    try:
        result = values(run(args.bin, "mux", container, source, "--audio", sound, "--fps", FPS, "--output", path,
                            "--log", log).stderr)
        if path.stat().st_size != int(result["bytes"]):
            return "the file has another size than reported"
        wanted, heard = expected(log.read_text())
        if len(wanted["video"]) != int(row["frames"]) or not heard:
            return "packets are missing"
        if text := difference(wanted, packets(path), TOLERANCE[container]):
            return text
        if errors := run("ffmpeg", "-v", "error", "-nostdin", "-y", "-i", path, "-map", "0:v", "-c", "copy", "-f", "h264",
                         video, "-map", "0:a", "-c", "copy", "-f", "adts", audio).stderr:
            return errors.strip()[-300:]
        if nal_units(video.read_bytes()) != nal_units(source.read_bytes()):
            return "the pictures changed"
        given = adts_packets(sound.read_bytes())
        if adts_packets(audio.read_bytes()) != [given[i % len(given)] for i in heard]:
            return "the sound changed"
        return ""
    except ValueError as e:
        return str(e)
    finally:
        for file in (path, log, video, audio):
            file.unlink(missing_ok=True)


def make_sound(args, folder):
    """AAC from a sweep of tones, so that nobody needs a clip with sound."""
    pcm, sound = folder / "sound.f32", folder / "sound.aac"
    run("ffmpeg", "-v", "error", "-f", "lavfi", "-i", f"aevalsrc=0.3*sin(400*t*t)|0.3*sin(300*t*t):s={RATE}:d=8",
        "-f", "f32le", pcm)
    run(args.bin, "enc", "aac", "run", pcm, "--bitrate", 128_000, "--output", sound)
    return sound


def check(args, rows, sound, folder):
    jobs = [(row, container) for row in rows.values() for container in CONTAINERS]
    with ThreadPoolExecutor(max(1, (os.cpu_count() or 2) // 4)) as pool:
        found = pool.map(lambda job: problem(args, *job, sound, folder), jobs)
        bad = [f"{row['stream_id']} in {container}: {text}" for (row, container), text in zip(jobs, found, strict=True) if text]
    print("\n".join([*bad, f"{len(bad)} of {len(jobs)} recordings are wrong"]), flush=True)
    return not bad


def run_wmedia(args, row, container, sound, repeat):
    cmd = [args.bin, "mux", container, streams.stream_path(row, args.root), "--audio", sound, "--fps", FPS, "--repeat", repeat]
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, _, memory = process.timed(cmd, log)
        log.seek(0)
        result = values(log.read())
    frames = int(result["frames"])
    return {"fps": frames / float(result["seconds"]), "memory": memory,
            "overhead": (int(result["bytes"]) - int(result["payload"])) / frames}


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
    repeat = args.seconds * FPS // int(row["frames"])
    source = folder / f"{row['stream_id']}.mp4"
    if not source.exists():
        run(args.bin, "mux", "mp4", streams.stream_path(row, args.root), "--audio", sound, "--fps", FPS, "--output", source)
    cpu, frames = cpu_load.host(), repeat * int(row["frames"])
    sides = {records.OURS: lambda: run_wmedia(args, row, container, sound, repeat),
             "ffmpeg": lambda: run_ffmpeg(args, source, container, repeat, frames)}
    samples = records.alternate({name: lambda run=run: cpu_load.alone(cpu, run) for name, run in sides.items()}, args.rounds)
    rows = []
    for name, runs in samples.items():
        rows += RECORDS.rows(args, version, records.middle(runs), muxer=name, container=container,
                             stream_id=row["stream_id"], stream_sha256=row["stream_sha256"], seconds=str(args.seconds))
    return rows


def speed(args, rows, sound, folder):
    version = records.versions(args.save)
    if not check(args, rows, sound, folder):
        raise ValueError("a wrong recording has no speed")
    measured = []
    for name, row in rows.items():
        for container in CONTAINERS:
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
    lines = ["| Container | Stream | Recording | Microseconds per frame, wmedia / FFmpeg | Peak memory MiB "
             "| Bytes per frame beside the data |", "|---|---|---:|---:|---:|---:|"]
    for key, (ours, other) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        lines.append(f"| {point['container']} | {point['stream_id']} | {int(point['seconds']) // 60} min "
                     f"| {1e6 / ours['fps']:.1f} / {1e6 / other['fps']:.1f} | {ours['memory']:.0f} / {other['memory']:.0f} "
                     f"| {ours['overhead']:.0f} |")
    return "\n".join(lines)


def worse(before, after, describe):
    """Points that need more of anything than in our record before."""
    for key in after.keys() & before.keys():
        commit, (old, _) = before[key]
        new, name = after[key][0], describe(RECORDS.names(key))
        if new["fps"] < old["fps"] * SLOWER:
            yield f"{name}: {1e6 / new['fps']:.1f} instead of {1e6 / old['fps']:.1f} us per frame at {commit}"
        for metric, limit in (("memory", MORE_MEMORY), ("overhead", MORE_BYTES)):
            if new[metric] > old[metric] * limit:
                yield f"{name}: {metric} rose from {old[metric]} at {commit} to {new[metric]} {UNITS[metric]}"


def report(args, rows):
    return RECORDS.report(args.results, args.machine, lambda row: row["stream_id"] in rows, table,
                          "{stream_id} in {container}".format_map, worse,
                          "changes of over 10% in time, 5% in memory or 0.5% in size for the worse")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "speed", "report"))
    streams.add_selection(parser)
    parser.add_argument("--bin", type=Path, default=binary(), help="release build")
    parser.add_argument("--seconds", type=int, default=HOUR, help="speed: length of the recording")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--save", action="store_true", help="speed: append to the results")
    parser.add_argument("--results", type=Path, default=RESULTS)
    parser.add_argument("--machine", help="report: name of the processor if not this one")
    args = parser.parse_args()
    args.root = args.root.expanduser()
    if args.action != "check" and not (args.stream or args.set):
        args.stream = list(STREAMS)
    args.set = args.set or (None if args.stream else "speed")
    # The muxers take no other format yet.
    args.codec = args.codec or "h264"
    if args.rounds < 1 or args.seconds < 60:
        parser.error("--rounds must be positive and --seconds at least 60")
    try:
        rows = streams.select(streams.pinned(), args)
        if args.action == "report":
            ok = report(args, rows)
        else:
            for name, row in rows.items():
                if not streams.stream_path(row, args.root).exists():
                    raise ValueError(f"{name} is missing. Run tools/common/streams.py sync")
            with tempfile.TemporaryDirectory() as name:
                folder = Path(name)
                ok = {"check": check, "speed": speed}[args.action](args, rows, make_sound(args, folder), folder)
    except (OSError, ValueError, cpu_load.BusyHost, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
    sys.exit(not ok)


if __name__ == "__main__":
    main()
