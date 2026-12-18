"""Pair two complete wmedia quality sweeps against the same verified controls."""
import argparse
from collections import defaultdict
import csv
import math
from pathlib import Path
import re
from statistics import mean, median
import subprocess
import sys
from tempfile import TemporaryDirectory

import report
import tracks


TARGET_HEADER = ("mode,clip,point,reference_target_percent,old_target_percent,new_target_percent,"
                 "psnr_delta_db,ssim_delta_db,vmaf_delta").split(",")
RATE_HEADER = "mode,clip,point,old_kbps,new_kbps,rate_change_percent".split(",")
CONTENT_HEADER = ("mode,metric,clips,contents,valid_contents,improved,unchanged,regressed,"
                  "median,omit_one_min,omit_one_max,worst_content,worst_delta").split(",")


def sweep(rows, mode):
    entries = {}
    for row in rows:
        if row["mode"] != mode:
            continue
        clip, point, side = row["clip"], int(row["point"]), row["side"]
        key = clip, point, side
        if (not clip or point < 0 or (not point and mode != "recording") or
                side not in ("reference", "wmedia") or row["pair"] != "0" or row["wall_fps"] or
                not re.fullmatch("[0-9a-f]{64}", row["sha256"]) or row.get("status", "ok") != "ok"):
            raise ValueError(f"expected a decoded quality row at {key}")
        if key in entries:
            raise ValueError(f"duplicate row {key}")
        if (not all(math.isfinite(float(row[k])) for k in ("kbps", "ssim", "psnr", "vmaf"))
                or float(row["kbps"]) <= 0 or not -1 <= float(row["ssim"]) <= 1):
            raise ValueError(f"invalid quality at {key}")
        entries[key] = row
    return entries


def paired_points(old, new, mode):
    a, b = sweep(old, mode), sweep(new, mode)
    if not a or a.keys() != b.keys():
        raise ValueError("expected the same non-empty operating points on both runs")
    for clip, point in sorted({(c, p) for c, p, _ in a}):
        ref, key = (clip, point, "reference"), (clip, point, "wmedia")
        if (key not in a or ref not in a or a[ref]["sha256"] != b[ref]["sha256"] or
                any(float(a[ref][k]) != float(b[ref][k]) for k in ("kbps", "ssim", "psnr", "vmaf"))):
            raise ValueError(f"missing pair or changed control at {clip} {point}")
        yield clip, point, a[ref], a[key], b[key]


def rate_changes(old, new, mode):
    output = []
    for clip, point, _, before, after in paired_points(old, new, mode):
        previous, current = float(before["kbps"]), float(after["kbps"])
        output.append([mode, clip, point, previous, current, round(100 * (current / previous - 1), 9)])
    return output


def compare(old, new, mode, curves=False):
    if mode == "recording" and not curves:
        raise ValueError("CRF points have no bitrate target")
    output = []
    for clip, point, control, before, after in paired_points(old, new, mode):
        if curves:
            for row, label in ((before, "reference"), (after, "wmedia")):
                output.append([label if k == "side" else row[k] for k in tracks.HEADER])
            continue
        shares = [float(r["kbps"]) * 100_000 / point for r in (control, before, after)]
        psnr, vmaf = (float(after[k]) - float(before[k]) for k in ("psnr", "vmaf"))
        x, y = (1 - float(r["ssim"]) for r in (before, after))
        ssim = round(10 * math.log10(x / y), 9) if x and y else "n/a"
        output.append([mode, clip, point, *(round(v, 9) for v in shares), round(psnr, 9), ssim, round(vmaf, 9)])
    return output


def by_content(rows, mode, clips, manifest):
    """Give each work one vote, including works with several resolutions or windows."""
    groups = defaultdict(list)
    seen = set()
    for row in rows:
        clip = row["clip"]
        if row["mode"] != mode or clip not in clips or clip in seen or clip not in manifest:
            raise ValueError(f"unexpected or repeated clip in {mode} deltas: {clip}")
        seen.add(clip)
        groups[manifest[clip]["content_id"]].append(row)
    if not seen or seen != clips:
        raise ValueError("missing clip in quality deltas")
    output = []
    for metric in TARGET_HEADER[-3:]:
        values = {}
        for content, windows in groups.items():
            # A missing window must not silently increase another window's weight.
            samples = [float(r[metric]) for r in windows if r[metric] != "n/a"]
            if not all(map(math.isfinite, samples)):
                raise ValueError(f"non-finite {metric} for {content}")
            if len(samples) == len(windows):
                values[content] = mean(samples)
        scores = sorted(values.values())
        improved = sum(v > 0 for v in scores)
        unchanged = scores.count(0)
        worst = min(values, key=values.get) if scores else ""
        # Removing the best and worst works gives the extremes over all omissions.
        low = median(scores[:-1]) if len(scores) > 1 else "n/a"
        high = median(scores[1:]) if len(scores) > 1 else "n/a"
        output.append([mode, metric, len(clips), len(groups), len(scores), improved, unchanged,
                       len(scores) - improved - unchanged, median(scores) if scores else "n/a",
                       low, high, worst, values.get(worst, "n/a")])
    return output


def shared_points(old, new, mode):
    for _, _, control, before, after in paired_points(old, new, mode):
        for row, side in ((control, "reference"), (before, "previous"), (after, "wmedia")):
            yield [side if k == "side" else row[k] for k in tracks.HEADER]


def integrate(paired, bd, option):
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "paired.csv"
        with path.open("w", newline="") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(tracks.HEADER)
            writer.writerows(paired)
        return subprocess.run([bd, option, "--full-precision", path], check=True,
                              stdout=subprocess.PIPE, text=True).stdout


def content_summary(paired, mode, manifest, bd):
    text = integrate(paired, bd, "--quality-delta")
    clips = {r[tracks.HEADER.index("clip")] for r in paired}
    return by_content(csv.DictReader(text.splitlines()), mode, clips, tracks.locked_rows(manifest))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("zero", "live", "recording"))
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--rates", action="store_true",
                       help="compare stream rates at the same CRF or requested bitrate")
    group.add_argument("--curves", action="store_true", help="emit a paired quality CSV for track_bd")
    group.add_argument("--shared-quality", type=Path, metavar="TRACK_BD",
                       help="compare both builds and their control over one shared quality interval")
    group.add_argument("--by-content", type=Path, metavar="TRACK_BD",
                       help="summarize measured-rate deltas by content using the track_bd executable")
    parser.add_argument("--manifest", type=Path, help="locked dataset recipe for --by-content")
    args = parser.parse_args()
    if args.manifest and not args.by_content:
        parser.error("--manifest requires --by-content")
    old, new = report.rows(args.old), report.rows(args.new)
    if args.shared_quality:
        points = shared_points(old, new, args.mode)
        sys.stdout.write(integrate(points, args.shared_quality, "--shared-quality"))
        return
    if args.rates:
        rows = rate_changes(old, new, args.mode)
        header = RATE_HEADER
    else:
        rows = compare(old, new, args.mode, args.curves or bool(args.by_content))
        header = tracks.HEADER if args.curves else TARGET_HEADER
    if args.by_content:
        rows = content_summary(rows, args.mode, args.manifest or tracks.DEFAULT, args.by_content)
        header = CONTENT_HEADER
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(header)
    writer.writerows(rows)


if __name__ == "__main__":
    main()
