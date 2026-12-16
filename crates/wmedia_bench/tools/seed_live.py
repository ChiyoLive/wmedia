"""GTE-4 follow-up. Compare the existing temporal seed switch only at Live 8 Mbps."""
import argparse
import csv
import os
from pathlib import Path
from statistics import median

import tracks
from gte import CLIPS, ROOT, inputs
from gte_report import ARCHIVE, check, group, read, verify_table
from seeds import RESULTS

FIELDS = ("test,policy,mode,clip,point,side,pair,kbps,filler_kbps,wall_fps,cpu_s_per_s,"
          "rss_mib,encode_fps,p95_ms,p99_ms,late,psnr,ssim,vmaf,sha256").split(",")
SWITCH = "WMEDIA_BENCH_TEMPORAL_SEED"


def collect(path):
    check(not any(k.startswith("WMEDIA_BENCH_") for k in os.environ), "unexpected bench tuning")
    args = argparse.Namespace(mode="live", tools="aq-tree-b-rdo-angles", no_bframes=False,
                              flat_b=False, encoder=ROOT / "target/release/wmedia_bench")
    with path.open("x", newline="") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(FIELDS)
        for _, r, source in inputs():
            for test, pairs in (("quality", 1), ("screen", 3)):
                args.test = test
                for pair in range(pairs):
                    for policy in ("TC" if pair == 1 else "CT"):
                        if policy == "T":
                            os.environ[SWITCH] = "1"
                        try:
                            row = tracks.measure(args, source, 1080, 8_000_000, True, pair,
                                                 fps=int(r["fps"]), frames=int(r["frame_count"]))
                        finally:
                            os.environ.pop(SWITCH, None)
                        writer.writerow([test, policy, *row])
                        f.flush()


def report(path, *, write=False):
    runs = group(read(path), "clip", "policy", "test")
    controls = {r["clip"]: r["stream_sha256"] for r in read(ARCHIVE / "runs.csv")}
    scores = []
    for name in CLIPS:
        for policy in "CT":
            quality, = runs.pop((name, policy, "quality"))
            speed = runs.pop((name, policy, "screen"))
            check([r["pair"] for r in speed] == ["0", "1", "2"], (name, policy))
            if policy == "C":
                check(quality["sha256"] == controls[name], name)
            for r in [quality, *speed]:
                check(r["sha256"] == quality["sha256"] and r["kbps"] == quality["kbps"]
                      and (r["mode"], r["side"], r["point"]) == ("live", "wmedia", "8000000"), r)
            result = {k: quality[k] for k in ("clip", "policy", "kbps", "psnr", "ssim", "vmaf")}
            for k in ("wall_fps", "cpu_s_per_s", "encode_fps", "p95_ms", "p99_ms"):
                result[k] = median(float(r[k]) for r in speed)
            scores.append(result)
    check(not runs, "unexpected Live runs")
    verify_table(path.with_name("live_scores.csv"), scores, write)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--collect", type=Path, help="measure into a new CSV in a private directory")
    action.add_argument("--audit", type=Path, default=RESULTS / "live.csv")
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
        report(args.collect, write=True)
    else:
        report(args.audit)
