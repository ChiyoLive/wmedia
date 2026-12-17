"""Audit complete H.264 ladders, including failed or absent points and independent repeats."""
import argparse
from collections import defaultdict
import csv
from math import isfinite
from pathlib import Path
from statistics import median
import subprocess
import sys

from compare_builds import CLIPS
import report
import tracks


METRICS = ("psnr_percent", "ssim_percent", "vmaf_percent")
FIELDS = ("mode,group,clip,content_id,category,width,height,fps,frames,points,verified,"
          "psnr_percent,ssim_percent,vmaf_percent,quality_ok,quality_issue,timed,repeated,missing_repeats,"
          "speed_passes,speed_ok,passed,min_fps,min_relative_percent,max_cpu_s_per_s,"
          "max_rss_mib,max_p99_ms,max_late_percent,min_rate_delta_percent,max_rate_delta_percent").split(",")


def inputs(splits, manifest=tracks.DEFAULT):
    """Use the manifest as the denominator even when a clip has no output."""
    pinned = tracks.locked_rows(manifest)
    return {k: r for k, r in pinned.items() if r["split"] in splits}


def group(row):
    if row["split"] == "regression":
        return "fixed" if row["clip_id"] in CLIPS else "platform"
    return row["split"]


def speed_rows(quality, curves, timed, log):
    points = {}
    for values in report.summarize(quality, timed, curves, log):
        mode, clip, point = values[:3]
        points[mode, clip, int(point)] = dict(zip(report.GUARDED_HEADER, values, strict=True))
    return points


def repeat_points(first):
    """Repeat prior close cases and the weakest ratio per clip, plus all protocol flags."""
    required = set()
    by_clip = defaultdict(list)
    for key, r in first.items():
        mode, clip, point = key
        by_clip[mode, clip].append(key)
        if (r["repeat_recommended"] or clip in CLIPS or
                (mode == "live" and (clip == "cdef-dance" or (clip == "zero-ad" and point == 2_000_000)))):
            required.add(key)
    for keys in by_clip.values():
        required.add(min(keys, key=lambda k: (first[k]["relative_percent"], k)))
    return required


def quality_issue(values, points, sides):
    """Keep a failed encode, a saturated reference and a measured loss distinct."""
    missing = [f"missing {side}" for side, rows in sides.items()
               if {int(r["point"]) for r in rows} != points]
    if missing:
        return " / ".join(missing)
    bad = []
    for name, value in zip(("psnr", "ssim", "vmaf"), values, strict=True):
        if value != "n/a" and isfinite(float(value)):
            if float(value) > 10:
                bad.append(f"{name} above limit")
            continue
        invalid = []
        for side, rows in sides.items():
            if len({r["sha256"] for r in rows}) < len(rows):
                invalid.append(f"duplicate {side} stream")
                continue
            samples = sorted((float(r["kbps"]), float(r[name])) for r in rows)
            if any(a >= b or x >= y for (a, x), (b, y) in zip(samples, samples[1:])):
                invalid.append(f"non-monotone {side} {name}")
        bad.extend(invalid or [f"no usable {name} overlap"])
    return " / ".join(dict.fromkeys(bad))


def score(modes, manifest, quality, curves, first, repeat, processes):
    expected = {(m, c): set(tracks.ladder(m, int(r["height"])))
                for m in modes for c, r in manifest.items()}
    verified = defaultdict(list)
    delta = defaultdict(list)
    for r in quality:
        m, c, p, side = r["mode"], r["clip"], int(r["point"]), r["side"]
        if (m, c) not in expected or side not in ("wmedia", "reference") or p <= 0:
            raise ValueError(f"unexpected quality row {m} {c} {p} {side}")
        expected[m, c].add(p)  # include any range extensions, never replace the original ladder
        verified[m, c, side].append(r)
        if side == "wmedia" and m != "recording":  # CRF points are not bitrate targets.
            delta[m, c].append(100 * (float(r["kbps"]) * 1000 / p - 1))
    if not repeat.keys() <= first.keys():
        raise ValueError("repeat without a first measurement")
    required = repeat_points(first)
    by_clip = report.unique(curves, ["mode", "clip"])
    late = defaultdict(list)
    for run, records in enumerate(processes):
        by_point = defaultdict(list)
        for r in records:
            if r["side"] == "wmedia":
                by_point[r["mode"], r["clip"], int(r["point"])].append(int(r["late"]))
        if by_point.keys() != (first if run == 0 else repeat).keys():
            raise ValueError("summary and process coverage differ")
        for (m, c, _), values in by_point.items():
            late[m, c].append(100 * median(values) / int(manifest[c]["frame_count"]))

    for (m, c), points in sorted(expected.items()):
        source = manifest[c]
        sides = {side: verified[m, c, side] for side in ("wmedia", "reference")}
        complete = points.intersection(*({int(r["point"]) for r in rows} for rows in sides.values()))
        curve = by_clip.get((m, c), {})
        values = [curve.get(metric, "n/a") for metric in METRICS]
        issue = quality_issue(values, points, sides)
        quality_ok = not issue
        keys = {(m, c, p) for p in points}
        missed = (keys & required) - repeat.keys()
        passed = sum(k in first and k not in missed and first[k]["speed_point_ok"] and
                     (k not in repeat or repeat[k]["speed_point_ok"]) for k in keys)
        speed_ok = passed == len(points)
        rows = [s[k] for s in (first, repeat) for k in keys if k in s]

        def extreme(f, name):
            return f((r[name] for r in rows), default="")

        yield [m, group(source), c, source["content_id"], source["category"], source["width"],
               source["height"], source["fps"], source["frame_count"], len(points), len(complete),
               *(report.display_metric(None if v == "n/a" else float(v)) for v in values),
               int(quality_ok), issue, len(keys & first.keys()), len(keys & repeat.keys()), len(missed),
               passed, int(speed_ok), int(quality_ok and speed_ok), extreme(min, "fps"),
               extreme(min, "relative_percent"), extreme(max, "cpu_s_per_s"), extreme(max, "rss_mib"),
               extreme(max, "p99_ms"), max(late[m, c], default=""),
               min(delta[m, c], default=""), max(delta[m, c], default="")]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="quality.csv plus timing and repeat CSVs and load logs")
    parser.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    parser.add_argument("--mode", action="append", choices=tracks.MODES)
    parser.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    parser.add_argument("--split", action="append", required=True, choices=("regression", "dev", "validation"))
    args = parser.parse_args()
    folder = args.directory
    quality = list(report.rows(folder / "quality.csv"))
    bd = subprocess.check_output([args.bd, "--full-precision", folder / "quality.csv"], text=True)
    curves = list(csv.DictReader(bd.splitlines()))
    processes, summaries = [], []
    for name in ("timing", "repeat"):
        records = list(report.rows(folder / f"{name}.csv"))
        processes.append(records)
        summaries.append(speed_rows(quality, curves, records, report.rows(folder / f"{name}-load.csv")))
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(FIELDS)
    manifest = inputs(args.split, args.manifest)
    for row in score(args.mode or ("zero", "live"), manifest, quality, curves, *summaries, processes):
        out.writerow(round(v, 3) if isinstance(v, float) else v for v in row)


if __name__ == "__main__":
    main()
