"""Run independent speed screens or verified RD sweeps. See results/tracks_protocol.md."""
import argparse
import csv
import hashlib
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import time

from corpus_manifest import rate


def parse_format(value):
    match = re.fullmatch(r"([0-9]+)x([0-9]+)@(.+)", value)
    if not match:
        raise ValueError("expected WIDTHxHEIGHT@FPS or WIDTHxHEIGHT@NUM/DEN")
    width, height = int(match[1]), int(match[2])
    if not (2 <= width <= 4096 and 64 <= height <= 2160 and width % 2 == height % 2 == 0):
        raise ValueError("invalid I420 dimensions")
    fps = rate(match[3])
    # Match Rust's u32 components and H.264 time_scale = 2 * numerator.
    if any(int(part) >= 1 << 32 for part in match[3].split("/")) or fps.numerator >= 1 << 31:
        raise ValueError("frame rate exceeds H.264 timing range")
    return width, height, fps


def command(args, source, height, point, ours, *, width, fps, frames):
    geometry = height if fps == 60 and (width, height) in ((1280, 720), (1920, 1080)) else f"{width}x{height}@{fps}"
    if ours:
        return [args.encoder.resolve(), "--track", args.mode, args.tools, point,
                geometry, frames, source] + (["--verify"] if args.test == "quality" else [])
    if args.mode == "zero":
        return [args.openh264.resolve(), source, height, point, frames]
    rc = (["--preset", "medium", "--crf", point] if args.mode == "recording" else
          ["--preset", "veryfast", "--bitrate", point//1000, "--vbv-maxrate",
           point//1000, "--vbv-bufsize", point//1000])
    extra = ["--bframes", 0] if args.no_bframes else []
    if args.flat_b:
        extra = ["--ref", 1, "--bframes", 1, "--b-pyramid", "none"]
    return ["x264", *rc, *extra, "--profile", "high", "--threads", 4, "--keyint", 60,
            "--input-csp", "i420", "--fps", fps, "--input-res", f"{width}x{height}",
            "--frames", frames, "--no-progress", "-o", "stream.264", source]


def timed(cmd, cwd, frames, fps):
    with (cwd / "tool.log").open("w+") as log:
        print(*cmd, file=sys.stderr)
        start = time.monotonic()
        with subprocess.Popen(list(map(str, cmd)), cwd=cwd, stdout=log, stderr=log) as proc:
            _, status, usage = os.wait4(proc.pid, 0)
            elapsed = time.monotonic() - start
            proc.returncode = os.waitstatus_to_exitcode(status)
            log.seek(0)
            details = log.read()
            print(details, file=sys.stderr)
            if proc.returncode:
                raise subprocess.CalledProcessError(proc.returncode, cmd)
    mem = usage.ru_maxrss / (1048576 if sys.platform == "darwin" else 1024)
    return [frames/elapsed, (usage.ru_utime+usage.ru_stime)*fps/frames, mem]


def verify(cwd, source, width, height, fps, ours):
    def ffmpeg(*args):
        return subprocess.run(["ffmpeg", "-nostats", "-hide_banner", "-xerror", *args],
                              cwd=cwd, check=True, stderr=subprocess.PIPE, text=True).stderr
    ffmpeg("-err_detect", "explode", "-i", "stream.264", "-fps_mode", "passthrough",
           "-pix_fmt", "yuv420p", "-f", "rawvideo", "decoded.yuv")
    decoded = cwd / "decoded.yuv"
    if decoded.stat().st_size != source.stat().st_size:
        raise ValueError("decoded frame count")
    if ours:
        subprocess.run(["cmp", "decoded.yuv", "recon.yuv"], cwd=cwd, check=True)
    raw = ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{width}x{height}", "-framerate", str(fps), "-i"]
    log = ffmpeg(*raw, decoded, *raw, source, "-filter_complex",
                 "[0:v]split=3[a][b][c];[1:v]split=3[x][y][z];"
                 "[a][x]psnr;[b][y]ssim;[c][z]libvmaf=n_threads=4", "-f", "null", "-")
    return [float(log.rsplit(key, 1)[1].split()[0])
            for key in ("average:", "All:", "VMAF score:")]


def check_live_budget(rows, bitrate, fps):
    # Carry fractional refills across packets, even when the bucket fills.
    capacity = credit = bitrate
    remainder = 0
    for index, row in enumerate(rows):
        credit -= int(row["packet_bytes"]) * 8
        if credit < 0:
            raise ValueError(f"Live VBV exceeded at decode index {index}")
        refill, remainder = divmod(bitrate * fps.denominator + remainder, fps.numerator)
        credit = min(capacity, credit + refill)


def measure(args, source, height, point, ours, pair, *, width=None, fps=60, frames=120):
    width = width or height*16//9
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        cmd = command(args, source, height, point, ours, width=width, fps=fps, frames=frames)
        resource = timed(cmd, cwd, frames, fps)
        stream = (cwd / "stream.264").read_bytes()
        latency = cwd / "latency.csv"
        times = [""] * 4
        if latency.exists():
            with latency.open() as file:
                rows = list(csv.DictReader(file))
            ns = sorted(int(r["encode_ns"]) for r in rows)
            latency_ns = sorted(int(r.get("latency_ns", r["encode_ns"])) for r in rows)
            depth = max(int(r.get("in_flight",1)) for r in rows)
            if depth != {"zero":1, "live":11, "recording":41}[args.mode]:
                raise ValueError("wrong queue depth")
            print(f"max_in_flight={depth}", file=sys.stderr)
            if len(ns) != frames or sum(int(r["packet_bytes"]) for r in rows) != len(stream):
                raise ValueError("packet count or length")
            if ours and args.mode == "live":
                check_live_budget(rows, point, fps)
            times = [frames*1e9/sum(ns), latency_ns[(frames*95-1)//100]/1e6,
                     latency_ns[(frames*99-1)//100]/1e6,
                     sum(n * fps.numerator > 1_000_000_000 * fps.denominator for n in latency_ns)]
        metrics = [""] * 3
        if args.test == "quality":
            metrics = verify(cwd, source, width, height, fps, ours)
            resource = [""] * 3  # Reconstruction I/O makes process costs asymmetric.
        filler = sum(len(n)+4 for n in stream.split(b"\0\0\0\1")[1:] if n and n[0]&31 == 12)
        label = "x264-ip" if args.no_bframes else ("wmedia" if ours else "reference")
        if args.flat_b:
            label = "x264-flat"
        return [args.mode, source.stem, point, label, pair,
                float(len(stream)*8*fps/(frames*1000)), float(filler*8*fps/(frames*1000)),
                *resource, *times, *metrics,
                hashlib.sha256(stream).hexdigest()]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["zero", "live", "recording"])
    parser.add_argument("test", choices=["screen", "quality", "confirm"])
    parser.add_argument("inputs", type=Path, nargs="+")
    parser.add_argument("--format", metavar="WIDTHxHEIGHT@FPS", type=parse_format,
                        help="Live/Recording I420 geometry and integer or rational FPS, e.g. 1920x1080@30000/1001")
    parser.add_argument("--frames", type=int, default=120, help="consecutive frames per input")
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    parser.add_argument("--openh264", type=Path)
    parser.add_argument("--side", choices=["reference", "candidate", "both"], default="both")
    parser.add_argument("--tools", default="aq")
    diagnostic = parser.add_mutually_exclusive_group()
    diagnostic.add_argument("--no-bframes", action="store_true",
                            help="diagnostic x264 quality sweep with --bframes 0")
    diagnostic.add_argument("--flat-b", action="store_true",
                            help="diagnostic x264 sweep with --ref 1 --bframes 1 --b-pyramid none")
    args = parser.parse_args()
    if args.frames < 41:
        parser.error("need at least 41 frames for queue depth checks")
    if args.format:
        if args.mode == "zero":
            parser.error("explicit format requires Live or Recording")
        width, height, fps = args.format
    if args.no_bframes or args.flat_b:
        if args.mode == "zero" or args.side != "reference" or args.test != "quality":
            parser.error("x264 diagnostics require Live or Recording quality --side reference")
    if args.mode == "zero" and args.side != "candidate" and not args.openh264:
        parser.error("zero needs --openh264 PATH")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,side,pair,kbps,filler_kbps,wall_fps,cpu_s_per_s,rss_mib,"
                    "encode_fps,p95_ms,p99_ms,late,psnr,ssim,vmaf,sha256".split(","))
    for path in args.inputs:
        if not args.format:
            match = re.search(r"(720|1080)$", path.stem)
            if not match:
                parser.error("expected 720 or 1080 suffix, or --format")
            height = int(match[0])
            width, fps = height*16//9, 60
        if path.stat().st_size != width*height*3//2*args.frames:
            raise ValueError(f"{path} must be {args.frames} I420 frames")
        recording = args.mode == "recording"
        grid = [22, 27, 32, 37] if recording else [x*(1 if height <= 720 else 2)*1000000
                                                  for x in (1, 2, 4, 8)]
        for point in ([grid[1 if recording else 2]] if args.test == "screen" else grid):
            for pair in range(1 if args.test == "quality" else 3):
                for ours in ([True, False] if pair == 1 else [False, True]):
                    if args.side == ("reference" if ours else "candidate"):
                        continue
                    row = measure(args, path.resolve(), height, point, ours, pair,
                                  width=width, fps=fps, frames=args.frames)
                    writer.writerow(round(x, 6) if isinstance(x, float) else x for x in row)
                    sys.stdout.flush()


if __name__ == "__main__":
    main()
