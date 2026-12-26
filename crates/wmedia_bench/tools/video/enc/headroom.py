"""Compute the time budget left at each guarded point, keeping the weaker repeat."""
import argparse
import csv
from pathlib import Path
import sys

import report
import scorecard

FIELDS = ("mode,clip,point,first_fps,first_reference_fps,repeat_fps,repeat_reference_fps,"
          "limiting_run,limiting_constraint,ms_per_frame,budget_ms_per_frame,time_margin_percent").split(",")


def margin(row):
    """Extra process time allowed, as a fraction of current time, with control fps fixed."""
    required = report.MIN_RELATIVE_PERCENT * row["ref_fps"] / 100
    return row["fps"] / required - 1, required, "relative"


def points(first, repeat):
    if not scorecard.repeat_points(first) <= repeat.keys() <= first.keys():
        raise ValueError("missing required repeat or repeat without a first measurement")
    for key, initial in sorted(first.items()):
        runs = {"first": initial}
        if key in repeat:
            runs["repeat"] = repeat[key]
        label = min(runs, key=lambda k: margin(runs[k])[0])
        worst = runs[label]
        available, required, constraint = margin(worst)
        yield [*key, initial["fps"], initial["ref_fps"], repeat.get(key, {}).get("fps", ""),
               repeat.get(key, {}).get("ref_fps", ""), label, constraint,
               1000 / worst["fps"], 1000 / required, 100 * available]


def read(folder):
    if (folder / "run.json").is_file():
        run, _ = report.completed(folder)
        if run["action"] != "accept":
            raise ValueError("headroom needs a full acceptance run")
    quality = list(report.rows(folder / "quality.csv"))
    curves = list(report.rows(folder / "curves.csv"))
    def summary(name):
        timed = list(report.rows(folder / f"{name}.csv"))
        return scorecard.speed_rows(quality, curves, timed, report.rows(folder / f"{name}-load.csv"))
    first = summary("timing")
    keys = {(r["mode"], r["clip"], int(r["point"])) for r in quality}
    if not keys or first.keys() != keys:
        raise ValueError("incomplete speed coverage")
    yield from points(first, summary("repeat"))


def main(argv=None, prog=None):
    p = argparse.ArgumentParser(prog=prog, description=__doc__)
    p.add_argument("folder", nargs="+", type=Path, help="complete confirmation outputs plus curves.csv")
    args = p.parse_args(argv)
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(FIELDS)
    seen = set()
    for folder in args.folder:
        for row in read(folder):
            key = tuple(row[:3])
            if key in seen:
                raise ValueError(f"overlapping measurements {key}")
            seen.add(key)
            out.writerow(row)
