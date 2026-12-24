"""Repeat the Mac QP 30 screen. Use a fresh output directory and verified I420 files."""
import csv
import re
import subprocess
import sys
from pathlib import Path
from time import perf_counter_ns


def timed(args):
    start = perf_counter_ns()
    run = subprocess.run(args, capture_output=True, check=True)
    elapsed = perf_counter_ns() - start
    return 120e9 / elapsed, (run.stdout + run.stderr).decode()


def screen(writer, binary, root, out, clip, height):
    width = height * 16 // 9
    source = root / f"{clip}.yuv"
    assert source.stat().st_size == 120 * width * height * 3 // 2
    first = None
    for i, order in enumerate(("wx", "xw", "wx"), 1):
        dest = out / f"{clip}-{i}"
        for encoder in order:
            if encoder == "w":
                w_wall, log = timed([
                    binary, "enc", "h264", "compare", "--high", "4", "--encode-only", "30", "--tools", "aq", dest,
                    str(width), str(height), "60", "120", source,
                ])
                w_fps = float(log.split("encode_fps=")[1])
            else:
                x_wall, log = timed([
                    "x264", "--preset", "veryfast", "--tune", "zerolatency",
                    "--profile", "high", "--keyint", "60", "--threads", "4",
                    "--qp", "30", "--ipratio", "1", "--no-scenecut", "--fps", "60",
                    "--input-res", f"{width}x{height}", "--input-csp", "i420",
                    "--no-progress", "-o", dest.with_suffix(".264"), source,
                ])
                dest.with_suffix(".log").write_text(log)
                x_fps = float(re.search(r"encoded 120 frames, ([\d.]+) fps", log)[1])
        packets = ((dest / "wmedia_30.264").read_bytes(), dest.with_suffix(".264").read_bytes())
        if first is None:
            first = packets
        elif first != packets:
            raise ValueError(f"non-deterministic stream for {clip}")
        with (dest / "latency_30.csv").open() as file:
            ns = sorted(int(row["encode_ns"]) for row in csv.DictReader(file))
        assert len(ns) == 120
        writer.writerow([clip, i, w_fps, x_fps, round(w_wall, 3), round(x_wall, 3),
                         ns[113], ns[118], sum(t * 60 > 10**9 for t in ns)])


if __name__ == "__main__":
    binary, root, out = map(Path, sys.argv[1:])
    out.mkdir()
    with (out / "times.csv").open("w", newline="") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(["clip", "run", "wmedia_fps", "x264_fps", "wmedia_wall_fps",
                         "x264_wall_fps", "p95_ns", "p99_ns", "late"])
        for height in (1080, 720):
            for kind in ("game", "camera", "screen"):
                screen(writer, binary, root, out, f"{kind}{height}", height)
                file.flush()
