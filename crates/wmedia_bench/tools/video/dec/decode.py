"""Check decoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import hashlib
from pathlib import Path
import re
from statistics import geometric_mean
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import cpu_load
import driver
import dual
import selection
import process
import records
import streams
import vpx_reference

RESULTS = records.BENCH / "research/video/dec/results.csv"
UNITS = {"fps": "1/s", "cpu": "ms/frame", "memory": "MiB", "delay": "packets",
         "latency_p95": "ms", "latency_p99": "ms", "first_frame": "ms",
         "live_p50": "ms", "live_p95": "ms", "live_p99": "ms", "download_p50": "ms", "download_p95": "ms"}
RECORDS = records.Records("decoder", ("decoder", "backend", "version", "stream_id", "stream_sha256", "threads"),
                          ("stream_id", "stream_sha256", "threads", "backend"), UNITS)
# What FFmpeg calls the same way to decode. Its pictures stay on the GPU like ours.
FFMPEG = {"software": [], **{name: ["-hwaccel", name + "va", "-hwaccel_output_format", name]
                             for name in ("d3d12", "d3d11")},
          # FFmpeg cannot call this decoder, so its own one stands next to it.
          "mf": []}
GPUS = ("d3d12", "d3d11")
# What we have no software decoder for.
GPU_ONLY = ("h265", "av1")
# What no GPU backend decodes.
SOFTWARE_ONLY = ("vp8",)
# What Media Foundation decodes here.
MF = ("h264",)
# How often the longer of two runs decodes the same stream in a row.
REPEAT = 5
# Packets per second of a live source, and the threads that software has for it.
LIVE_FPS = 60
LIVE_THREADS = 8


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


def may_reject(args, row):
    """Only our own decoders have no limits for the size."""
    return bool(row["needs"]) and (args.backend != "software" or row["needs"] != "picture_size")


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
    result = process.values(text)
    if "unsupported" in result:
        return "" if may_reject(args, row) else f"rejected: {result['unsupported']}"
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
    workers = 3 if args.backend in GPUS else max(1, process.available_cpus() // 2)
    with ThreadPoolExecutor(workers) as pool:
        for (row, threads), text in zip(jobs, pool.map(run, jobs), strict=True):
            if text:
                bad += 1
                print(f"{row['stream_id']} with {threads} threads {text}", flush=True)
    lacking = sum(may_reject(args, row) for row in rows.values())
    print(f"{len(rows)} streams, {lacking} with features that a decoder may reject, {bad} of {len(jobs)} runs failed")
    return not bad


def run_wmedia(args, row, threads):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(wmedia(args, row, "run", threads=threads), log)
        log.seek(0)
        result = process.values(log.read())
    frames = int(result["frames"])
    if frames != int(row["frames"]) or "unsupported" in result:
        raise ValueError(f"{row['stream_id']}: wmedia returned {frames} pictures")
    return {"fps": frames / float(result["seconds"]), "cpu": cpu * 1000 / frames, "memory": memory,
            "delay": int(result["delay_packets"]), "latency_p95": float(result["latency_p95_ms"]),
            "latency_p99": float(result["latency_p99_ms"]), "first_frame": float(result["first_frame_ms"])}


def run_ffmpeg(args, row, threads):
    decoder = ["-c:v", row["codec"]] if getattr(args, "reference", None) == "both" else []
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-benchmark", "-threads", threads,
           *FFMPEG[args.backend], *decoder, "-i", path_of(args, row), "-fps_mode", "passthrough", "-f", "null", "-"]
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


def paced(args, row, threads, *rest):
    """What the driver prints when packets come at a fixed rate."""
    done = subprocess.run(list(map(str, wmedia(args, row, "run", "--pace", LIVE_FPS, *rest, threads=threads))),
                          stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, text=True)
    result = process.values(done.stderr)
    if done.returncode or result.get("frames") != row["frames"]:
        raise ValueError(f"{row['stream_id']}: failed with packets in real time: {done.stderr.strip()[-300:]}")
    return result


def live(args, row, threads):
    """From when a packet is due to its picture."""
    result = paced(args, row, threads)
    return {f"live_p{p}": float(result[f"latency_p{p}_ms"]) for p in (50, 95, 99)}


def download(args, row, threads):
    """Copying each picture from the GPU to memory. A run of its own, because it delays the pictures."""
    result = paced(args, row, threads, "--download")
    return {f"download_p{p}": float(result[f"download_p{p}_ms"]) for p in (50, 95)}


def repeated(args, row, folder):
    """The same stream several times in a row. Each begins with a keyframe and its parameter sets."""
    path = Path(folder) / f"{row['stream_id']}.{row['codec']}"
    data = path_of(args, row).read_bytes()
    with path.open("wb") as file:
        if getattr(args, "reference", "ffmpeg") != "ffmpeg":
            # Keep IVF timestamps monotonically increasing across copies. Count packets,
            # not visible pictures, since VP9 can have invisible frames.
            if data[:4] != b"DKIF" or data[4:8] != b"\0\0\x20\0":
                raise ValueError("expected a 32-byte IVF header")
            packets, at = [], 32
            while at < len(data):
                size = int.from_bytes(data[at:at + 4], "little")
                if not size or at + 12 + size > len(data):
                    raise ValueError("invalid IVF packet length")
                packets.append((at, size))
                at += 12 + size
            file.write(data[:24] + (len(packets) * REPEAT).to_bytes(4, "little") + data[28:32])
            for index in range(REPEAT):
                for number, (at, size) in enumerate(packets, index * len(packets)):
                    file.write(size.to_bytes(4, "little") + number.to_bytes(8, "little"))
                    file.write(data[at + 12:at + 12 + size])
            return row | {"path": path, "frames": str(int(row["frames"]) * REPEAT)}
        file.write(data)
        # An IVF file has one header of 32 bytes.
        again = data[32:] if data.startswith(b"DKIF") else data
        for _ in range(1, REPEAT):
            file.write(again)
    return row | {"path": path, "frames": str(int(row["frames"]) * REPEAT)}


def measure(args, version, row, threads):
    """The rows of one stream and thread count."""
    mode = getattr(args, "reference", "ffmpeg")
    cpu = cpu_load.host()
    controls = DECODERS
    if mode != "ffmpeg":
        vpx_reference.check(args, row, path_of(args, row), threads)
        controls = {records.OURS: run_wmedia,
                    "libvpx": lambda a, r, t: vpx_reference.measure(a, r, path_of(a, r), t)}
        if mode == "both":
            controls["ffmpeg"] = run_ffmpeg
    with tempfile.TemporaryDirectory() as folder:
        # Starting takes as long as many pictures on a GPU and with many threads. The difference of two
        # lengths leaves it out. One software thread runs for seconds, where the start does not matter.
        single = args.backend == "software" and threads == 1
        lengths = [row] if single else [row, repeated(args, row, folder)]

        def side(run):
            return lambda: [cpu_load.alone(cpu, lambda r=r: run(args, r, threads)) for r in lengths]
        samples = dual.trials({decoder: side(run) for decoder, run in controls.items()}, args.rounds)
    rows = []
    protocol = f"{row['codec']}/decode/x{1 if single else REPEAT}/{LIVE_FPS}Hz"
    if mode != "ffmpeg":
        kind = "both" if mode == "both" else "direct"
        codec = row["codec"]
        row_mt = f"/row-mt={int(threads > 1)}" if codec == "vp9" else ""
        ffmpeg = f"/ffmpeg={codec}" if mode == "both" else ""
        protocol = f"{codec}/{kind}/x{1 if single else REPEAT}/{LIVE_FPS}Hz/ivf-stream{row_mt}{ffmpeg}/{args.identity}"
    for decoder, runs in samples.items():
        # First the medians, because the CPU time to start varies.
        result, *longer = map(records.middle, zip(*runs, strict=True))
        if longer:
            result = records.difference(result, *longer, [int(r["frames"]) for r in lengths], ("first_frame",))
        if decoder == records.OURS and (args.backend != "software" or threads == LIVE_THREADS):
            result |= cpu_load.alone(cpu, lambda: live(args, row, threads))
        if decoder == records.OURS and args.backend in GPUS:
            result |= cpu_load.alone(cpu, lambda: download(args, row, threads))
        rows += RECORDS.rows(args, version, result, decoder=decoder, backend=args.backend, stream_id=row["stream_id"],
                             stream_sha256=row["stream_sha256"], threads=str(threads),
                             protocol=protocol)
    return rows


def speed(args, rows):
    mode = getattr(args, "reference", "ffmpeg")
    version = records.versions(args) if mode == "ffmpeg" else vpx_reference.prepare(args)
    lacking = [name for name, row in rows.items() if may_reject(args, row)]
    if lacking:
        raise ValueError(f"cannot time streams that a decoder may reject: {', '.join(lacking)}")
    if not check(args, rows):
        raise ValueError("a wrong decoder has no speed")
    measured = []
    for name, row in rows.items():
        for threads in args.threads:
            point = measure(args, version, row, threads)
            measured += point
            print(f"{name} with {threads} threads", file=sys.stderr, flush=True)
            # What is done stays if another program disturbs the rest.
            if args.save and mode != "both":
                RECORDS.append(args.results, point)
    if mode == "both":
        return dual.finish(args, RECORDS, measured, "libvpx")
    print(table(measured))
    return True


def table(rows):
    """Markdown with our value, FFmpeg's and the ratio of the speeds."""
    control = "libvpx" if any(row["decoder"] == "libvpx" for row in rows) else "FFmpeg"
    lines = [f"| Stream | Backend | Threads | fps, wmedia / {control} | Ratio | CPU ms per frame | Memory MiB "
             "| Delay in packets | Latency p95 / p99 ms | Live latency p50 / p95 / p99 ms | Copy to memory p50 / p95 ms | First frame ms |",
             "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|"]
    ratios = defaultdict(list)

    def small(value):
        return f"{value:.1f}" if value >= 1 else f"{value:.2f}"
    for key, (ours, other) in RECORDS.points(rows).items():
        ratio = ours["fps"] / other["fps"]
        point = RECORDS.names(key)
        backend, threads = point["backend"], point["threads"]

        # Not every point has them.
        def optional(name, *percents):
            found = [ours.get(f"{name}_p{p}") for p in percents]
            return "–" if None in found else " / ".join(f"{v:.1f}" for v in found)
        ratios[f"{backend} with {threads}"].append(ratio)
        lines.append(f"| {point['stream_id']} | {backend} | {threads} "
                     f"| {ours['fps']:.0f} / {other['fps']:.0f} "
                     f"| {ratio:.0%} | {small(ours['cpu'])} / {small(other['cpu'])} "
                     f"| {ours['memory']:.0f} / {other['memory']:.0f} | {ours['delay']:.0f} "
                     f"| {ours['latency_p95']:.1f} / {ours['latency_p99']:.1f} "
                     f"| {optional('live', 50, 95, 99)} | {optional('download', 50, 95)} | {ours['first_frame']:.0f} |")
    means = ", ".join(f"{geometric_mean(v):.0%} for {k}" for k, v in ratios.items())
    return "\n".join(lines) + f"\n\nMean speed relative to {control} by backend and threads: {means}."


def describe(point):
    return "{stream_id} on {backend} with {threads} threads".format(**point)


def report(args, rows):
    """Each backend next to its own last record."""
    machine = args.machine or process.machine()
    locked = streams.pinned()

    def codec(row):
        # The archive does not name it. Streams that have left the lock were all H.264.
        if "protocol" in row:
            return row["protocol"].split("/")[0]
        return locked.get(row["stream_id"], {"codec": "h264"})["codec"]

    def wanted(row):
        kind = row.get("protocol", "").split("/")[1:2]
        mode = "both" if kind == ["both"] else "libvpx" if kind == ["direct"] else "ffmpeg"
        expected = getattr(args, "reference", "ffmpeg") if row["backend"] == "software" else "ffmpeg"
        if mode != expected:
            return False
        return (codec(row) == args.codec and (rows is None or row["stream_id"] in rows)
                and (not args.backend or row["backend"] == args.backend)
                and (not args.threads or int(row["threads"]) in args.threads))

    recorded = {row["backend"] for row in RECORDS.read(args.results)
                if row["machine"] == machine and wanted(row)}
    if not recorded:
        raise ValueError("no records of this machine")
    ok = True
    for backend in filter(recorded.__contains__, FFMPEG):
        print(f"## {backend}\n")
        if backend == "software" and getattr(args, "reference", "ffmpeg") == "both":
            ok &= dual.report(args, RECORDS, "libvpx", wanted, rows)
            continue
        control = "libvpx" if backend == "software" and getattr(args, "reference", "") == "libvpx" else "FFmpeg"
        ok &= RECORDS.report(args.results, args.machine,
                             lambda row, b=backend: wanted(row) and row["backend"] == b, table, describe,
                             limit=f"more than {1 - records.SLOWER:.0%} slower relative to {control}")
        print()
    return ok


def thread_counts(text):
    counts = [process.available_cpus() if t == "all" else int(t) for t in text.split(",")]
    if min(counts) < 1:
        raise argparse.ArgumentTypeError("expected positive numbers or all")
    return list(dict.fromkeys(counts))


def perform(args):
    if args.codec in ("vp8", "vp9"):
        if args.backend in (None, "software"):
            if args.reference or args.require_target:
                args.backend = "software"
            dual.validate(args)
        elif args.reference not in (None, "ffmpeg") or args.csv or args.require_target:
            raise ValueError("only the software decoder has other references than FFmpeg")
        else:
            args.reference = "ffmpeg"
    if args.damage is not None and args.action != "check":
        raise ValueError("damage injection is only for check")
    if args.action == "report":
        return report(args, selection.stream_filter(args, codec=args.codec))
    if not args.backend and args.codec in GPU_ONLY:
        raise ValueError(f"only GPUs decode {args.codec}, so choose a --backend")
    args.backend = args.backend or "software"
    default = "1" if args.backend != "software" else "1,4,8,all" if args.action == "speed" else "1,4"
    args.threads = args.threads or thread_counts(default)
    if args.backend != "software" and args.threads != [1]:
        raise ValueError("only the software decoder takes threads")
    return {"check": check, "speed": speed}[args.action](args, selection.checked_streams(args, codec=args.codec))


def main(argv, prog, codec):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, encoded=True)
    if codec in ("vp8", "vp9"):
        dual.options(parser, "libvpx")
    parser.set_defaults(codec=codec)
    without = {"software": GPU_ONLY, **dict.fromkeys(GPUS, SOFTWARE_ONLY)}
    backends = [name for name in FFMPEG if (codec in MF if name == "mf" else codec not in without[name])]
    default = "default software" if "software" in backends else "required to measure"
    parser.add_argument("--backend", choices=backends, help=f"{default}, reports include all backends")
    parser.add_argument("--threads", type=thread_counts, help="for example 1,4,8,all. Only for software")
    parser.add_argument("--damage", type=int, metavar="SEED", help="check damaged streams with this seed")
    driver.run(parser, RESULTS, perform, argv)
