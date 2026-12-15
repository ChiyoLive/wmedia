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


def command(args, source, height, point, ours):
    if ours:
        return [args.encoder.resolve(), "--track", args.mode, args.tools, point,
                height, 120, source] + (["--verify"] if args.test == "quality" else [])
    if args.mode == "zero":
        return [args.openh264.resolve(), source, height, point, 120]
    rc = (["--preset", "medium", "--crf", point] if args.mode == "recording" else
          ["--preset", "veryfast", "--bitrate", point//1000, "--vbv-maxrate",
           point//1000, "--vbv-bufsize", point//1000])
    extra = ["--bframes", 0] if args.no_bframes else []
    if args.flat_b:
        extra = ["--ref", 1, "--bframes", 1, "--b-pyramid", "none"]
    return ["x264", *rc, *extra, "--profile", "high", "--threads", 4, "--keyint", 60,
            "--input-csp", "i420", "--fps", 60, "--input-res", f"{height*16//9}x{height}",
            "--frames", 120, "--no-progress", "-o", "stream.264", source]


def timed(cmd, cwd):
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
    return [120/elapsed, (usage.ru_utime+usage.ru_stime)/2, mem]


def verify(cwd, source, height, ours):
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
    raw = ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{height*16//9}x{height}", "-i"]
    log = ffmpeg(*raw, decoded, *raw, source, "-filter_complex",
                 "[0:v]split=3[a][b][c];[1:v]split=3[x][y][z];"
                 "[a][x]psnr;[b][y]ssim;[c][z]libvmaf=n_threads=4", "-f", "null", "-")
    return [float(log.rsplit(key, 1)[1].split()[0])
            for key in ("average:", "All:", "VMAF score:")]


def measure(args, source, height, point, ours, pair):
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        resource = timed(command(args, source, height, point, ours), cwd)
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
            if len(ns) != 120 or sum(int(r["packet_bytes"]) for r in rows) != len(stream):
                raise ValueError("packet count or length")
            times = [120e9/sum(ns), latency_ns[113]/1e6, latency_ns[118]/1e6, sum(n*60 > 1e9 for n in latency_ns)]
        metrics = [""] * 3
        if args.test == "quality":
            metrics = verify(cwd, source, height, ours)
            resource = [""] * 3  # Reconstruction I/O makes process costs asymmetric.
        filler = sum(len(n)+4 for n in stream.split(b"\0\0\0\1")[1:] if n and n[0]&31 == 12)
        label = "x264-ip" if args.no_bframes else ("wmedia" if ours else "reference")
        if args.flat_b:
            label = "x264-flat"
        return [args.mode, source.stem, point, label, pair,
                len(stream)*.004, filler*.004, *resource, *times, *metrics,
                hashlib.sha256(stream).hexdigest()]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=["zero", "live", "recording"])
    parser.add_argument("test", choices=["screen", "quality", "confirm"])
    parser.add_argument("inputs", type=Path, nargs="+")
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
    if args.no_bframes or args.flat_b:
        if args.mode == "zero" or args.side != "reference" or args.test != "quality":
            parser.error("x264 diagnostics require Live or Recording quality --side reference")
    if args.mode == "zero" and args.side != "candidate" and not args.openh264:
        parser.error("zero needs --openh264 PATH")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,side,pair,kbps,filler_kbps,wall_fps,cpu_s_per_s,rss_mib,"
                    "encode_fps,p95_ms,p99_ms,late,psnr,ssim,vmaf,sha256".split(","))
    for path in args.inputs:
        height = int(re.search(r"(720|1080)$", path.stem)[0])
        if path.stat().st_size != height*16//9*height*180:
            raise ValueError(f"{path} must be 120 I420 frames")
        recording = args.mode == "recording"
        grid = [22, 27, 32, 37] if recording else [x*(1 if height == 720 else 2)*1000000
                                                  for x in (1, 2, 4, 8)]
        for point in ([grid[1 if recording else 2]] if args.test == "screen" else grid):
            for pair in range(1 if args.test == "quality" else 3):
                for ours in ([True, False] if pair == 1 else [False, True]):
                    if args.side == ("reference" if ours else "candidate"):
                        continue
                    row = measure(args, path.resolve(), height, point, ours, pair)
                    writer.writerow(round(x, 6) if isinstance(x, float) else x for x in row)
                    sys.stdout.flush()


if __name__ == "__main__":
    main()
