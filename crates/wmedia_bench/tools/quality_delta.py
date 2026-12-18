"""Compare paired wmedia quality sweeps or check sensitivity to a new control run."""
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
BD_FIELDS = ("psnr_percent", "ssim_percent", "vmaf_percent")
REPLAY_HEADER = ["mode", "clip", "points", "changed_controls", "max_abs_rate_change_percent",
                 *(f"{run}_{field}" for run in ("original", "replay") for field in BD_FIELDS)]
MEASUREMENTS = ("kbps", "ssim", "psnr", "vmaf")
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
        if (not all(math.isfinite(float(row[k])) for k in MEASUREMENTS)
                or float(row["kbps"]) <= 0 or not -1 <= float(row["ssim"]) <= 1):
            raise ValueError(f"invalid quality at {key}")
        entries[key] = row
    return entries


def same_observation(a, b):
    return a["sha256"] == b["sha256"] and all(float(a[k]) == float(b[k]) for k in MEASUREMENTS)


def paired_points(old, new, mode):
    a, b = sweep(old, mode), sweep(new, mode)
    if not a or a.keys() != b.keys():
        raise ValueError("expected the same non-empty operating points on both runs")
    for clip, point in sorted({(c, p) for c, p, _ in a}):
        ref, key = (clip, point, "reference"), (clip, point, "wmedia")
        if key not in a or ref not in a or not same_observation(a[ref], b[ref]):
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


def labelled_points(control, before, after):
    if control is not None:
        yield [control[k] for k in tracks.HEADER]
    for row, side in ((before, "previous"), (after, "wmedia")):
        yield [side if k == "side" else row[k] for k in tracks.HEADER]


def shared_points(old, new, mode):
    for _, _, control, before, after in paired_points(old, new, mode):
        yield from labelled_points(control, before, after)


def crf_sweeps(old, new, old_tail, new_tail):
    """Hold the control fixed. Only the two candidate curves gain extra samples."""
    a, b = (sweep(rows, "recording") for rows in (old_tail, new_tail))
    clips = {c for c, _, _ in a}
    expected = {(c, p, "wmedia") for c in clips for p in tracks.CRF_TAIL}
    if not clips or a.keys() != expected or b.keys() != expected:
        raise ValueError("expected matching wmedia CRF tails with one row per clip and point")
    pairs = {(c, p): rows for c, p, *rows in paired_points(old, new, "recording") if c in clips}
    if pairs.keys() != {(c, p) for c in clips for p in tracks.RECORDING_CRF}:
        raise ValueError("expected the standard Recording ladder for each extended clip")
    endpoint = tracks.CRF_TAIL[0]
    for c in clips:
        key = c, endpoint, "wmedia"
        for row, replay in zip(pairs[c, endpoint][1:], (a[key], b[key]), strict=True):
            if not same_observation(row, replay):
                raise ValueError(f"changed wmedia stream or measurements at {c} CRF {endpoint}")
    points = [entry for rows in pairs.values() for entry in labelled_points(*rows)]
    yield endpoint, points.copy()
    for p in tracks.CRF_TAIL[1:]:
        for c in sorted(clips):
            key = c, p, "wmedia"
            points.extend(labelled_points(None, a[key], b[key]))
        yield p, points.copy()


def integrate(paired, bd, option=None):
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "paired.csv"
        with path.open("w", newline="") as f:
            writer = csv.writer(f, lineterminator="\n")
            writer.writerow(tracks.HEADER)
            writer.writerows(paired)
        flags = [option] if option else []
        return subprocess.run([bd, *flags, "--full-precision", path], check=True,
                              stdout=subprocess.PIPE, text=True).stdout


def matched_controls(original, replay, mode, *, require_candidate):
    """Validate an entire control sweep before comparing matched operating points."""
    first, second = sweep(original, mode), sweep(replay, mode)
    keys = {(c, p, "reference") for c, p, _ in first}
    if not keys or second.keys() != keys:
        raise ValueError("need a reference-only replay of every point")
    if len(first) != 2 * len(keys) and (require_candidate or first.keys() != keys):
        raise ValueError("missing candidate rows in the original sweep")
    counts = defaultdict(int)
    matched = []
    for key in sorted(keys):
        clip, point, _ = key
        a, b = first[key], second[key]
        changed = a["sha256"] != b["sha256"]
        if not changed:
            # Older quality tables stored kbps to six decimal places.
            if (round(float(a["kbps"]), 6) != round(float(b["kbps"]), 6) or
                    any(float(a[k]) != float(b[k]) for k in ("psnr", "ssim", "vmaf"))):
                raise ValueError(f"changed measurements on an identical control at {clip} {point}")
            b = a
        counts[clip] += 1
        matched.append((a, b, first.get((clip, point, "wmedia"))))
    if min(counts.values()) < 4:
        raise ValueError("expected at least four paired points per clip")
    return matched


def control_effect(original, variant, mode, bd):
    """Measure the rate cost of changing the control against its own original curve."""
    rows = []
    for a, b, _ in matched_controls(original, variant, mode, require_candidate=False):
        # track_bd calls its second input side wmedia. This label stays
        # inside the temporary file. Neither observation is a wmedia run.
        rows.extend(([a[k] for k in tracks.HEADER],
                     ["wmedia" if k == "side" else b[k] for k in tracks.HEADER]))
    return integrate(rows, bd)


def tool_points(original, candidate_variant, control_variant, mode):
    """Pair the two tool states of both encoders on exactly the same input grid."""
    original = list(original)
    controls = matched_controls(original, control_variant, mode, require_candidate=True)
    changed = {(r["clip"], int(r["point"])): r for _, r, _ in controls}
    rows = []
    for clip, point, ref, base, variant in paired_points(original, candidate_variant, mode):
        for role, row in (("reference", ref), ("wmedia", base),
                          ("reference_variant", changed[clip, point]), ("wmedia_variant", variant)):
            rows.append([role if k == "side" else row[k] for k in tracks.HEADER])
    return rows


def control_replay(original, replay, mode, bd):
    """Keep every candidate observation fixed and replace one entire control sweep."""
    changes = defaultdict(list)
    pairs = ([], [])
    for a, b, candidate in matched_controls(original, replay, mode, require_candidate=True):
        changed = a["sha256"] != b["sha256"]
        changes[a["clip"]].append((changed, abs(float(b["kbps"]) / float(a["kbps"]) - 1)))
        for rows, ref in zip(pairs, (a, b), strict=True):
            for row in (ref, candidate):
                rows.append([row[k] for k in tracks.HEADER])
    curves = []
    for rows in pairs:
        text = integrate(rows, bd)
        table = report.unique(csv.DictReader(text.splitlines()), ["mode", "clip"])
        if table.keys() != {(mode, c) for c in changes}:
            raise ValueError("missing or unexpected control replay curves")
        curves.append(table)
    output = []
    for clip, points in changes.items():
        metrics = [curve[mode, clip][k] for curve in curves for k in BD_FIELDS]
        if not all(v == "n/a" or math.isfinite(float(v)) for v in metrics):
            raise ValueError(f"non-finite control replay for {clip}")
        changed, rates = zip(*points)
        output.append([mode, clip, len(points), sum(changed), round(100 * max(rates), 9), *metrics])
    return output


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
    group.add_argument("--control-replay", type=Path, metavar="TRACK_BD",
                       help="compare old with a reference-only replay in new, holding wmedia fixed")
    group.add_argument("--control-effect", type=Path, metavar="TRACK_BD",
                       help="measure BD-rate of the new reference sweep against the old reference")
    group.add_argument("--tool-effect", type=Path, nargs=2, metavar=("REFERENCE_VARIANT", "TRACK_BD"),
                       help="measure both encoders' changes on a shared four-curve quality interval")
    group.add_argument("--curves", action="store_true", help="emit a paired quality CSV for track_bd")
    group.add_argument("--shared-quality", type=Path, metavar="TRACK_BD",
                       help="compare both builds and their control over one shared quality interval")
    group.add_argument("--by-content", type=Path, metavar="TRACK_BD",
                       help="summarize measured-rate deltas by content using the track_bd executable")
    parser.add_argument("--manifest", type=Path, help="locked dataset recipe for --by-content")
    parser.add_argument("--crf-tail", type=Path, nargs=2, metavar=("OLD", "NEW"),
                        help="repeat --shared-quality for the clips in both Recording tail CSVs")
    args = parser.parse_args()
    if args.manifest and not args.by_content:
        parser.error("--manifest requires --by-content")
    if args.crf_tail and (args.mode != "recording" or not args.shared_quality):
        parser.error("--crf-tail requires recording --shared-quality")
    old, new = report.rows(args.old), report.rows(args.new)
    if args.crf_tail:
        writer = csv.writer(sys.stdout, lineterminator="\n")
        for last, points in crf_sweeps(old, new, *map(report.rows, args.crf_tail)):
            text = integrate(points, args.shared_quality, "--shared-quality")
            header, *rows = csv.reader(text.splitlines())
            if last == tracks.CRF_TAIL[0]:
                writer.writerow(["last_crf", *header])
            writer.writerows([last, *row] for row in rows)
        return
    if args.shared_quality:
        points = shared_points(old, new, args.mode)
        sys.stdout.write(integrate(points, args.shared_quality, "--shared-quality"))
        return
    if args.control_effect:
        sys.stdout.write(control_effect(old, new, args.mode, args.control_effect))
        return
    if args.tool_effect:
        variant, bd = args.tool_effect
        points = tool_points(old, new, report.rows(variant), args.mode)
        sys.stdout.write(integrate(points, bd, "--tool-effect"))
        return
    if args.control_replay:
        rows = control_replay(old, new, args.mode, args.control_replay)
        header = REPLAY_HEADER
    elif args.rates:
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
