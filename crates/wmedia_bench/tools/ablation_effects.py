"""Summarize quality regressions and measure interactions for the frozen option screens."""
import argparse
from collections import defaultdict
import csv
from math import isfinite, log10
from pathlib import Path
from statistics import median

import ablate
import report
import scorecard

IMPACT = ("mode,variant,options_removed,changed_hashes,new_failures,recovered_points,"
          "measurable,fixed_ok,platform_ok,dev_ok,lost_clips,gained_clips,lost_curves,"
          "max_increase_pp,largest_loss,max_reduction_pp,largest_gain,median_ssim_delta_pp").split(",")
EFFECT = ("mode,joint,a,b,clip,point,missing,rate_ratio_delta_percent,psnr_interaction_db,"
          "ssim_interaction_db,vmaf_interaction").split(",")


def metrics(row):
    vals = tuple(float(row[name]) if row[name] != "n/a" else float("nan") for name in scorecard.METRICS)
    return vals if all(map(isfinite, vals)) else ()


def passes(vals):
    return bool(vals) and max(vals) <= 10


def effect(base, a, b, ab):
    """Differences of changes at fixed target rate. Rate itself is multiplicative."""
    def contrast(fn):
        return (fn(ab) - fn(b)) - (fn(a) - fn(base))

    ratio = float(ab["kbps"]) * float(base["kbps"]) / (float(a["kbps"]) * float(b["kbps"]))
    return [100*(ratio - 1), contrast(lambda r: float(r["psnr"])),
            contrast(lambda r: -10*log10(1 - float(r["ssim"]))),
            contrast(lambda r: float(r["vmaf"]))]


def axes(mode):
    for name, opts in ablate.JOINT[mode].items():
        if len(opts.split()) == 2:
            yield name, *opts.split()
    if mode == "live":
        yield "pair_all", "pair_cost", "PAIRED_SEARCH_QP"
        yield "pair_all", "pair_search", "LIVE_MIDPOINT"
        yield "pair_gate", "motion_run", "B_PAIR_QP"


def interactions(mode, original, screens):
    for joint, a, b in axes(mode):
        for clip, point in sorted(original):
            data = [v.get((clip, point)) for v in (original, screens[a], screens[b], screens[joint])]
            missing = [name for name, row in zip(("base", a, b, joint), data) if not row or not row["sha256"]]
            yield [mode, joint, a, b, clip, point, " ".join(missing),
                   *([""] * 4 if missing else effect(*data))]


def impact(mode, name, omitted, original, screen, prior, curves, groups):
    if original.keys() != screen.keys() or prior.keys() != curves.keys() or prior.keys() != groups.keys():
        raise ValueError("coverage mismatch")
    before = {k for k, r in original.items() if r and r["sha256"]}
    after = {k for k, r in screen.items() if r["sha256"]}
    changed = sum(original[k]["sha256"] != screen[k]["sha256"] for k in before & after)
    old = {k for k in prior if passes(prior[k])}
    new = {k for k in curves if passes(curves[k])}
    lost = sorted(k for k in prior if prior[k] and not curves[k])
    delta = [(y - x, f"{clip}/{metric}") for clip in sorted(prior) if prior[clip] and curves[clip]
             for metric, x, y in zip(ablate.MEASURES, prior[clip], curves[clip], strict=True)]
    worst, best = max(delta), min(delta)
    ssim = median(d for d, label in delta if label.endswith("/ssim"))
    return [mode, name, len(omitted), changed, len(before - after), len(after - before),
            sum(bool(v) for v in curves.values()),
            *(sum(groups[c] == g for c in new) for g in ("fixed", "platform", "dev")),
            " ".join(sorted(old - new)), " ".join(sorted(new - old)), " ".join(lost),
            *worst, -best[0], best[1], ssim]


def output(path, header, rows):
    with path.open("w") as file:
        writer = csv.writer(file, lineterminator="\n")
        writer.writerow(header)
        for row in rows:
            writer.writerow(round(v, 6) if isinstance(v, float) else v for v in row)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("baseline", type=Path, help="contains the verified quality and curves tables")
    parser.add_argument("directory", type=Path, help="contains screens.csv and ablation_report.py curves.csv")
    args = parser.parse_args()
    groups = {c: scorecard.group(r) for c, r in scorecard.inputs(("regression", "dev")).items()}
    base, prior = defaultdict(dict), defaultdict(dict)
    screens = defaultdict(lambda: defaultdict(dict))
    variants = defaultdict(lambda: defaultdict(dict))
    for r in report.rows(args.baseline / "quality.csv"):
        table = base[r["mode"]]
        key = (r["clip"], int(r["point"]))
        table.setdefault(key, None)
        if r["side"] == "wmedia":
            table[key] = r
    for r in report.rows(args.baseline / "curves.csv"):
        prior[r["mode"]][r["clip"]] = metrics(r)
    for r in report.rows(args.directory / "screens.csv"):
        screens[r["mode"]][r["variant"]][r["clip"], int(r["point"])] = r
    for r in report.rows(args.directory / "curves.csv"):
        variants[r["mode"]][r["variant"]][r["clip"]] = metrics(r)
    summary, effects = [], []
    for m in ablate.JOINT:
        for name, omit in ablate.variants(m).items():
            summary.append(impact(m, name, omit, base[m], screens[m][name], prior[m],
                                  variants[m][name], groups))
        effects.extend(interactions(m, base[m], screens[m]))
    output(args.directory / "impact.csv", IMPACT, summary)
    output(args.directory / "interactions.csv", EFFECT, effects)


if __name__ == "__main__":
    main()
