"""GTE-5. Collect and audit paired four-way diamond experiments on Apple silicon."""
import argparse
import csv
import os
import shutil
import subprocess
import tempfile
from math import isfinite
from pathlib import Path
from statistics import fmean, median

import tpl
import tracks
from gte import ROOT, CLIPS, inputs
from gte_report import ARCHIVE, check, group, read, save, verify_table

RESULTS = ARCHIVE.parent / "pruning"
BINS = ROOT / "target/gte5-bin"
# Each policy occupies every position once, with balanced immediate predecessors.
ORDERS = ("CPFH", "PHCF", "HFPC", "FCHP")
FIELDS = ("policy,mode,clip,point,side,pair,kbps,filler_kbps,wall_fps,cpu_s_per_s,"
          "rss_mib,encode_fps,p95_ms,p99_ms,late,psnr,ssim,vmaf,sha256").split(",")


def screen(folder):
    folder.mkdir(parents=True, exist_ok=False)
    controls = {r["clip"]: r["stream_sha256"] for r in read(ARCHIVE / "runs.csv")}
    args = argparse.Namespace(mode="live", tools="aq-tree-b-rdo-angles", test="screen",
                              no_bframes=False, flat_b=False)
    with (folder / "timing.csv").open("x", newline="") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(FIELDS)
        for n, (name, row, source) in enumerate(inputs()):
            for pair in range(len(ORDERS)):
                for policy in ORDERS[(pair+n) % len(ORDERS)]:
                    args.encoder = BINS / ("control" if policy == "C" else policy)
                    result = tracks.measure(args, source, 1080, 8_000_000, True, pair,
                                            fps=int(row["fps"]), frames=int(row["frame_count"]))
                    check(result[-1] == controls[name], ("stream changed", name, policy, pair))
                    writer.writerow([policy, *result])
                    f.flush()


def shadow(folder, workspace):
    """All four SADs are recomputed in the encoder unit-test build."""
    counts, runs = [], []
    for name, row, source in inputs():
        base = workspace / "control" / name
        base.mkdir(parents=True, exist_ok=True)
        subprocess.run([BINS / "control", "--track", "live", "aq-tree-b-rdo-angles",
                        "8000000", "1920x1080@" + row["fps"], row["frame_count"], source,
                        "--verify"], cwd=base, check=True)
    for policy in "PHF":
        env = dict(os.environ, WMEDIA_GTE5=policy)
        subprocess.run(["cargo", "test", "--release", "--offline", "--locked",
                        "-p", "wmedia_dsp", "--lib", "integer_diamond"], cwd=ROOT,
                       check=True, env=env)
        os.environ["WMEDIA_GTE5"] = policy
        try:
            for name, out, receipt in tpl.controls_for("bound", workspace / policy):
                base = workspace / "control" / name
                for left, right in (("stream.264", "control.264"), ("recon.yuv", "control.yuv")):
                    subprocess.run(["cmp", base / left, out / right], check=True)
                counts.extend(dict(clip=name, policy=policy, **r) for r in read(out / "bound.csv"))
                runs.append(dict(policy=policy, **receipt))
        finally:
            os.environ.pop("WMEDIA_GTE5", None)
    save(folder / "counts.csv", counts)
    save(folder / "runs.csv", runs)


def collect(folder):
    check(not any(k.startswith("WMEDIA_BENCH_") or k == "WMEDIA_GTE5" for k in os.environ),
          "unexpected tuning")
    check((BINS / "control").is_file(), "build the frozen control first")
    check('option_env!("WMEDIA_GTE5")' in
          (ROOT / "crates/wmedia_dsp/src/h264/motion/neon.rs").read_text(),
          "apply the archived trial patch first")
    for policy in "PHF":
        subprocess.run(["cargo", "build", "--locked", "--offline", "--release", "--features",
                        "rayon", "-p", "wmedia_bench", "--bin", "wmedia_bench"],
                       cwd=ROOT, env=dict(os.environ, WMEDIA_GTE5=policy), check=True)
        shutil.copy2(ROOT / "target/release/wmedia_bench", BINS / policy)
    screen(folder)
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        shadow(folder, Path(tmp))


def coverage(rows, *keys):
    indexed = group(rows, *keys)
    check(all(len(v) == 1 for v in indexed.values()), ("duplicate", keys))
    return {k: v[0] for k, v in indexed.items()}


def batches(counts):
    index = coverage(counts, "clip", "step", "policy")
    totals = {}
    for name in CLIPS:
        for step in ("1", "2", "4"):
            last = 0
            total = None
            for policy in "PHF":
                key = name, step, policy
                check(key in index, key)
                row = index.pop(key)
                full, rejected = int(row["full"]), int(row["rejected"])
                if total is None:
                    total = full + rejected
                # For each diamond the bounds satisfy P <= H <= F.
                check(total > 0 and full + rejected == total and last <= rejected <= total, key)
                last = rejected
                prev, skipped = totals.get((name, policy), (0, 0))
                totals[name, policy] = prev + total, skipped + rejected
    check(not index, "unexpected counts")
    return totals


def audit(folder):
    controls = {r["clip"]: r for r in read(ARCHIVE / "runs.csv")}
    receipts = coverage(read(folder / "runs.csv"), "clip", "policy")
    timing = read(folder / "timing.csv")
    schedule = [(name, str(pair), p) for n, name in enumerate(CLIPS)
                for pair in range(4) for p in ORDERS[(n+pair) % 4]]
    check([(r["clip"], r["pair"], r["policy"]) for r in timing] == schedule, "timing order")
    for name in CLIPS:
        base = controls[name]
        for p in "PHF":
            check((name, p) in receipts, (name, p))
            receipt = receipts.pop((name, p))
            for k in ("fps", "input_sha256", "stream_sha256", "recon_sha256"):
                check(receipt[k] == base[k], (name, p, k))
            check(receipt["decoded_sha256"] == base["recon_sha256"], (name, p, "decode"))
        rows = [r for r in timing if r["clip"] == name]
        check(len({(r["kbps"], r["filler_kbps"]) for r in rows}) == 1, (name, "rate"))
        for r in rows:
            check((r["mode"], r["point"], r["side"]) == ("live", "8000000", "wmedia"), name)
            check(r["sha256"] == base["stream_sha256"], (name, "bitstream"))
            for k in ("wall_fps", "cpu_s_per_s", "encode_fps", "rss_mib", "kbps"):
                check(0 < float(r[k]) and isfinite(float(r[k])), (name, k))
    check(not receipts, "unexpected runs")
    return coverage(timing, "clip", "pair", "policy"), batches(read(folder / "counts.csv"))


def scores(timing, counts):
    for name in CLIPS:
        for p in "PHF":
            total, rejected = counts[name, p]
            row = dict(clip=name, policy=p, batches=total, rejected=rejected,
                       rejected_pct=100*rejected/total)
            for metric in ("wall_fps", "cpu_s_per_s", "encode_fps"):
                base, trial = ([float(timing[name, str(i), arm][metric]) for i in range(4)]
                               for arm in ("C", p))
                row["control_" + metric] = median(base)
                row[metric] = median(trial)
                row[metric + "_ratio"] = median(t/b for t, b in zip(trial, base))
            yield row


def decide(rows):
    wall = [r["wall_fps_ratio"] for r in rows]
    wins = sum(x > 1 for x in wall)
    cpu = fmean(r["cpu_s_per_s_ratio"] for r in rows)
    return dict(wins=wins, wall_fps_ratio=fmean(wall), cpu_s_per_s_ratio=cpu,
                repeat=int(wins >= 3 and fmean(wall) >= 1.01 and cpu <= 1))


def report(folder, *, write=False):
    rows = list(scores(*audit(folder)))
    decisions = [dict(policy=p, **decide([r for r in rows if r["policy"] == p])) for p in "PHF"]
    verify_table(folder / "scores.csv", rows, write)
    verify_table(folder / "decision.csv", decisions, write)
    return decisions


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--collect", type=Path, help="new output folder, requires trial patch")
    mode.add_argument("--audit", type=Path, default=RESULTS, help="offline archive to verify")
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
    for decision in report(args.collect or args.audit, write=bool(args.collect)):
        print(decision)
