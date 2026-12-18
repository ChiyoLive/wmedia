"""Pair two complete wmedia quality sweeps against the same verified controls."""
import argparse
import csv
import math
from pathlib import Path
import re
import sys

import report
import tracks


TARGET_HEADER = ("mode,clip,point,reference_target_percent,old_target_percent,new_target_percent,"
                 "psnr_delta_db,ssim_delta_db,vmaf_delta").split(",")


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


def compare(old, new, mode, curves=False):
    if mode == "recording" and not curves:
        raise ValueError("CRF points have no bitrate target")
    a, b = sweep(old, mode), sweep(new, mode)
    if not a or a.keys() != b.keys():
        raise ValueError("expected the same non-empty operating points on both runs")
    output = []
    for clip, point in sorted({(c, p) for c, p, _ in a}):
        ref, key = (clip, point, "reference"), (clip, point, "wmedia")
        if (key not in a or ref not in a or a[ref]["sha256"] != b[ref]["sha256"] or
                any(float(a[ref][k]) != float(b[ref][k]) for k in ("kbps", "ssim", "psnr", "vmaf"))):
            raise ValueError(f"missing pair or changed control at {clip} {point}")
        before, after = a[key], b[key]
        if curves:
            for row, label in ((before, "reference"), (after, "wmedia")):
                output.append([label if k == "side" else row[k] for k in tracks.HEADER])
            continue
        shares = [float(r["kbps"]) * 100_000 / point for r in (a[ref], before, after)]
        psnr, vmaf = (float(after[k]) - float(before[k]) for k in ("psnr", "vmaf"))
        x, y = (1 - float(r["ssim"]) for r in (before, after))
        ssim = round(10 * math.log10(x / y), 9) if x and y else "n/a"
        output.append([mode, clip, point, *(round(v, 9) for v in shares), round(psnr, 9), ssim, round(vmaf, 9)])
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("mode", choices=("zero", "live", "recording"))
    parser.add_argument("old", type=Path)
    parser.add_argument("new", type=Path)
    parser.add_argument("--curves", action="store_true",
                        help="emit a paired quality CSV for track_bd instead of target differences")
    args = parser.parse_args()
    rows = compare(report.rows(args.old), report.rows(args.new), args.mode, args.curves)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(tracks.HEADER if args.curves else TARGET_HEADER)
    writer.writerows(rows)


if __name__ == "__main__":
    main()
