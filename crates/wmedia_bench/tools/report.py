"""Join verified curves and timed repeats. Output one row per measured speed point."""
import argparse
import csv
from collections import defaultdict
from pathlib import Path
from statistics import median
import subprocess
import sys


def rows(path):
    with path.open(newline="") as file:
        yield from csv.DictReader(file)


def unique(records, keys):
    out = {}
    for row in records:
        key = tuple(row[k] for k in keys)
        if key in out:
            raise ValueError(f"duplicate row {key}")
        out[key] = row
    return out


def summarize(quality, timed, bd):
    keys = ["mode", "clip", "point", "side"]
    verified = unique(quality, keys)
    unique(timed, keys + ["pair"])
    curves = unique(bd, ["mode", "clip"])
    pairs = defaultdict(lambda: defaultdict(list))
    for row in timed:
        mode, clip, point, side = key = tuple(row[k] for k in keys)
        if side not in ("wmedia", "reference") or row["pair"] not in ("0", "1", "2"):
            raise ValueError(f"unexpected replicate {key}")
        if key not in verified:
            raise ValueError(f"missing quality run {key}")
        # Threaded x264 ABR can vary across invocations. Always check wmedia
        # and the deterministic OpenH264 control against the decoded sweep.
        if side == "wmedia" or mode == "zero":
            if not row["sha256"] or row["sha256"] != verified[key]["sha256"]:
                raise ValueError(f"timed bitstream differs from verified encode {key}")
        pairs[mode, clip, point][side].append(row)
    for (mode, clip, point), sides in sorted(pairs.items()):
        if any(len(sides[s]) != 3 for s in ("wmedia", "reference")):
            raise ValueError(f"incomplete pairs for {mode} {clip} {point}")

        def med(side, metric):
            return median(float(r[metric]) for r in sides[side])

        speed = [med(s, "wall_fps") for s in ("wmedia", "reference")]
        ratio = 100 * speed[0] / speed[1]
        curve = curves[mode, clip]
        metrics = [curve[f"{m}_percent"] for m in ("psnr", "ssim", "vmaf")]
        # Never promote a single speed point to a whole-track pass.
        yield [mode, clip, point, *speed, ratio, *metrics,
               *(med(s, k) for k in ("cpu_s_per_s", "rss_mib") for s in ("wmedia", "reference")),
               med("wmedia", "p95_ms"), med("wmedia", "p99_ms"),
               int(speed[0] >= 60 and ratio >= 95),
               int(all(value != "n/a" and float(value) <= 10 for value in metrics))]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("timed", type=Path)
    parser.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    args = parser.parse_args()
    bd = subprocess.check_output([args.bd, args.quality], text=True)
    output = list(summarize(list(rows(args.quality)), list(rows(args.timed)),
                            csv.DictReader(bd.splitlines())))
    if not output:
        parser.error("no timing data")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,fps,ref_fps,relative_percent,psnr_percent,ssim_percent,"
                    "vmaf_percent,cpu_s_per_s,ref_cpu_s_per_s,rss_mib,ref_rss_mib,p95_ms,p99_ms,"
                    "speed_point_ok,curve_ok".split(","))
    for row in output:
        writer.writerow(round(x, 3) if isinstance(x, float) else x for x in row)


if __name__ == "__main__":
    main()
