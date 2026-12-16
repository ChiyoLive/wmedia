"""Run GTE-1 on the four locked development works. No network access."""
import argparse
import csv
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time

from corpus import cache_root, check_pair, clip_path, digest, pixels
from corpus_manifest import DEFAULT, load

CLIPS = ("exvs", "ananta", "ohka-art", "shaka-driving")
ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / "target" / "gte1"
TEST = "gte::live::live_pairs"


def inputs():
    lock = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    check_pair(load(DEFAULT), lock)
    if len({lock[name]["content_id"] for name in CLIPS}) != 4:
        raise ValueError("expected four different works")
    for name in CLIPS:
        row = lock[name]
        if (row["split"], row["width"], row["height"], row["fps"]) not in {
            ("dev", "1920", "1080", "30"), ("dev", "1920", "1080", "60")
        }:
            raise ValueError(f"unexpected source {name}")
        source = clip_path(row, cache_root()).resolve()
        pixels(row, source)
        yield name, row, source


FLAGS = ["--release", "--locked", "--offline", "--features", "rayon"]


def measure(stage, out, source, fps):
    print(stage, out.name, flush=True)
    env = dict(os.environ, WMEDIA_GTE_OUT=str(out), WMEDIA_GTE_INPUT=str(source),
               WMEDIA_GTE_FPS=fps, WMEDIA_GTE_STAGE=stage)
    start = time.monotonic()
    log = out / f"{stage}.log"
    command = ["cargo", "test", *FLAGS, "-p", "wmedia_h264_enc", "--lib", TEST,
               "--", "--exact", "--ignored", "--nocapture"]
    with log.open("w") as f, subprocess.Popen(command, cwd=ROOT, env=env, stdout=f,
                                              stderr=subprocess.STDOUT) as proc:
        _, status, usage = os.wait4(proc.pid, 0)
        proc.returncode = os.waitstatus_to_exitcode(status)
        if proc.returncode:
            raise RuntimeError(f"replay failed, see {log}")
    elapsed = time.monotonic() - start
    rss = usage.ru_maxrss / (1048576 if sys.platform == "darwin" else 1024)
    return log, elapsed, usage.ru_utime + usage.ru_stime, rss


def run(stage):
    if stage == "plan":
        subprocess.run(["cargo", "build", *FLAGS, "-p", "wmedia_bench", "--bin", "wmedia_bench"],
                       cwd=ROOT, check=True)
    else:
        for name in CLIPS:
            folder = WORK / name
            digest(folder / "manifest.csv", (folder / "plan.sha256").read_text().splitlines()[0])
    for name, row, source in inputs():
        out = WORK / name
        out.mkdir(parents=True, exist_ok=True)
        fps = row["fps"]
        log, elapsed, cpu, rss = measure(stage, out, source, fps)
        if log.read_text().count(f"collect={str(stage == 'collect').lower()}") != 8:
            raise ValueError(f"incomplete test run, see {log}")
        signature = [digest(out / f) for f in
                     ("manifest.csv", "control.csv", "control.264", "control.yuv")]
        receipt = out / "plan.sha256"
        if stage == "plan":
            # Check that instrumentation has not changed the normal bench.
            with tempfile.TemporaryDirectory(dir=WORK) as tmp:
                subprocess.run([ROOT / "target/release/wmedia_bench", "--track", "live",
                                "aq-tree-b-rdo-angles", "8000000", f"1920x1080@{fps}",
                                row["frame_count"], source, "--verify"], cwd=tmp, check=True)
                digest(Path(tmp) / "stream.264", signature[2])
                digest(Path(tmp) / "recon.yuv", signature[3])
            receipt.write_text("\n".join(signature) + "\n")
        elif receipt.read_text().splitlines() != signature:
            raise ValueError(f"{name}: control changed since planning")
        else:
            with (out / "usage.csv").open("w", newline="") as f:
                writer = csv.writer(f, lineterminator="\n")
                writer.writerow(["wall_s", "cpu_s", "peak_mib"])
                writer.writerow([f"{elapsed:.3f}", f"{cpu:.3f}",
                                 f"{rss:.3f}"])
        print(f"{name}: {elapsed:.2f}s, verified {signature[2]}", flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stage", choices=["plan", "collect"])
    run(parser.parse_args().stage)
