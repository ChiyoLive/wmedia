"""Join verified curves and timed repeats. Output one row per measured speed point."""
import argparse
import csv
import json
import math
import re
from collections import defaultdict
from itertools import groupby
from math import isfinite
from pathlib import Path
from statistics import median
import subprocess
import sys

import _common  # noqa: F401
import corpus
import process
from cpu_load import GROUP_LIMIT, PREFLIGHT_LIMIT, RUN_LIMIT

MIN_RELATIVE_PERCENT = 90
REPEAT_BAND = 5

HEADER = ("mode,clip,point,fps,ref_fps,relative_percent,psnr_percent,ssim_percent,"
          "vmaf_percent,cpu_s_per_s,ref_cpu_s_per_s,rss_mib,ref_rss_mib,p95_ms,p99_ms,"
          "speed_point_ok,curve_ok").split(",")
GUARDED_HEADER = HEADER + ["min_pair_percent", "max_pair_percent", "pairs_ok", "repeat_recommended"]


def evidence_files(action, mode):
    files = ["curves.csv", "quality_status.csv", "summary.txt"]
    if mode == "live":
        files.append("delay.csv")
    if action == "accept":
        files.append("scorecard.csv")
    for stage in (["screen"] if action == "screen" else ["timing", "repeat"]):
        files.extend((f"{stage}.csv", f"{stage}-load.csv"))
    return files


def completed(folder):
    """Check the evidence before replaying a product run or borrowing a control."""
    if not (folder / "outcome.json").is_file():
        raise ValueError(f"{folder}: incomplete run")
    outcome = json.loads((folder / "outcome.json").read_text())
    run = json.loads((folder / "run.json").read_text())
    evidence = outcome.get("evidence", {})
    if (run.get("schema", 1) >= 2 or evidence) and set(evidence) != set(evidence_files(outcome["action"], outcome["mode"])):
        raise ValueError("incomplete run evidence")
    for filename, digest in (("run.json", outcome["run_sha256"]), ("quality.csv", outcome["quality_sha256"]),
                             *evidence.items()):
        if not re.fullmatch("[a-f0-9]{64}", digest):
            raise ValueError("invalid run evidence")
        corpus.digest(folder / filename, digest)
    if (run["action"] != outcome["action"] or run["control"]["mode"] != outcome["mode"]
            or len(run["control"]["inputs"]) != outcome["inputs"]):
        raise ValueError("run and outcome disagree")
    return run, outcome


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


def zero_profile(rows):
    """Keep untagged archives separate from both SPS-verified profiles."""
    profiles = set()
    for r in rows:
        if r["mode"] != "zero" or r["side"] != "wmedia":
            continue
        match = re.fullmatch(r"wmedia/\d+/\d+/0/(baseline|high)/gop\d+", r.get("execution", ""))
        profiles.add(match[1] if match else "")
    if len(profiles) > 1:
        raise ValueError("mixed ZeroLatency profiles")
    return next(iter(profiles), "")


def zero_control(rows):
    """One reference per ZeroLatency profile, including extensions and different clips."""
    zero = [r for r in rows if r["mode"] == "zero"]
    controls = {r.get("execution", "openh264").split("/")[0] for r in zero if r["side"] == "reference"}
    if len(controls) > 1:
        raise ValueError("mixed ZeroLatency controls")
    control = next(iter(controls), "")
    profile = zero_profile(zero)
    if profile and control and control != {"baseline": "openh264", "high": "x264"}[profile]:
        raise ValueError("ZeroLatency profile and control differ")
    return control


def point_deltas(candidate, reference):
    """Compare actual payloads and decoded scores at one nominal operating point."""
    values = []
    for row in (candidate, reference):
        rate, psnr, ssim, vmaf = (float(row[k]) for k in ("kbps", "psnr", "ssim", "vmaf"))
        if rate <= 0 or not all(map(math.isfinite, (rate, psnr, ssim, vmaf))):
            raise ValueError("point comparison requires positive rates and finite metrics")
        values.append((rate, psnr, ssim, vmaf))
    (rate, *ours), (ref_rate, *theirs) = values
    return [rate, ref_rate, 100 * (rate / ref_rate - 1),
            *(a - b for a, b in zip(ours, theirs))]


def check_load(timed, log):
    """Require one accepted attempt per uninterrupted AB, BA, AB group."""
    def key(row):
        return row["mode"], row["clip"], row["point"]

    accepted = set()
    for row in log:
        if row["accepted"] == "0":
            continue
        point = key(row)
        if row["accepted"] != "1" or point in accepted:
            raise ValueError(f"invalid or duplicate acceptance {point}")
        if not (0 <= float(row["before_cores"]) <= PREFLIGHT_LIMIT
                and 0 <= float(row["background_cores"]) <= GROUP_LIMIT
                and 0 <= float(row["peak_run_cores"]) <= RUN_LIMIT):
            raise ValueError(f"busy timing group {point}")
        accepted.add(point)
    order = [("reference", "0"), ("wmedia", "0"), ("wmedia", "1"),
             ("reference", "1"), ("reference", "2"), ("wmedia", "2")]
    for point, records in groupby(timed, key):
        if [(r["side"], r["pair"]) for r in records] != order:
            raise ValueError(f"wrong timing order {point}")
        if point not in accepted:
            raise ValueError(f"missing load acceptance {point}")
        accepted.remove(point)
    if accepted:
        raise ValueError(f"missing timing data {sorted(accepted)}")


def display_metric(value):
    if value is None:
        return "n/a"
    # Keep enough digits to see which side of the limit a near miss is on.
    return str(value) if round(value, 3) == 10 else f"{value:.3f}"


def summarize(quality, timed, bd, load=None, *, deltas=False):
    if load is not None:
        check_load(timed, load)
    keys = ["mode", "clip", "point", "side"]
    verified = unique(quality, keys)
    zero = zero_control(verified.values())
    unique(timed, keys + ["pair"])
    curves = unique(bd, ["mode", "clip"])
    pairs = defaultdict(lambda: defaultdict(list))
    for row in timed:
        mode, clip, point, side = key = tuple(row[k] for k in keys)
        if side not in ("wmedia", "reference") or row["pair"] not in ("0", "1", "2"):
            raise ValueError(f"unexpected replicate {key}")
        if key not in verified:
            raise ValueError(f"missing quality run {key}")
        if row.get("execution") != verified[key].get("execution"):
            raise ValueError(f"timed execution settings differ from verified encode {key}")
        if not isfinite(float(row["wall_fps"])) or float(row["wall_fps"]) <= 0:
            raise ValueError(f"invalid timing {key}")
        # Threaded x264 ABR can vary across invocations. Always check wmedia
        # and the deterministic OpenH264 control against the decoded sweep.
        if side == "wmedia" or (mode == "zero" and zero != "x264"):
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
        values = [curve[f"{m}_percent"] for m in ("psnr", "ssim", "vmaf")]
        metrics = [float(v) if v != "n/a" else None for v in values]
        curve_ok = all(v is not None and isfinite(v) and v <= 10 for v in metrics)
        diagnostics = []
        if load is not None:
            # Keep the protocol's ratio of medians. Pairwise results flag
            # sensitivity to run order or noise, including on a median pass.
            runs = [(float(a["wall_fps"]), float(b["wall_fps"]))
                    for a, b in zip(sides["wmedia"], sides["reference"])]
            ratios = [100 * a / b for a, b in runs]
            passes = sum(r >= MIN_RELATIVE_PERCENT for r in ratios)
            repeat = 0 < passes < 3 or abs(ratio - MIN_RELATIVE_PERCENT) <= REPEAT_BAND
            diagnostics = [min(ratios), max(ratios), passes, int(repeat)]
        # Never promote a single speed point to a whole-track pass.
        extra = []
        if deltas:
            extra = point_deltas(verified[mode, clip, point, "wmedia"],
                                 verified[mode, clip, point, "reference"])
        yield [mode, clip, point, *speed, ratio, *map(display_metric, metrics),
               *(med(s, k) for k in ("cpu_s_per_s", "rss_mib") for s in ("wmedia", "reference")),
               med("wmedia", "p95_ms"), med("wmedia", "p99_ms"),
               int(ratio >= MIN_RELATIVE_PERCENT),
               int(curve_ok), *diagnostics, *extra]


def main(argv=None, prog=None):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("timed", type=Path)
    parser.add_argument("--bd", type=Path, default=process.binary("examples/track_bd"))
    parser.add_argument("--point-deltas", action="store_true",
                        help="append measured rates and score differences at each paired setting")
    parser.add_argument("--load-log", type=Path, help="check CPU limits and pair order, flag repeats")
    args = parser.parse_args(argv)
    bd = subprocess.check_output([args.bd, "--full-precision", args.quality], text=True)
    output = list(summarize(list(rows(args.quality)), list(rows(args.timed)),
                            csv.DictReader(bd.splitlines()),
                            rows(args.load_log) if args.load_log else None, deltas=args.point_deltas))
    if not output:
        parser.error("no timing data")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    fields = list(GUARDED_HEADER if args.load_log else HEADER)
    if args.point_deltas:
        fields.extend(["kbps", "ref_kbps", "bitrate_delta_percent", "psnr_delta_db",
                       "ssim_delta", "vmaf_delta"])
    writer.writerow(fields)
    for row in output:
        # Preserve small SSIM differences without changing the legacy columns.
        writer.writerow(round(x, 6 if field.endswith("_delta") else 3) if isinstance(x, float) else x
                        for field, x in zip(fields, row, strict=True))
