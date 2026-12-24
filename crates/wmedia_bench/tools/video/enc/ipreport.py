"""Audit and compare complete ipbench ladders at measured rates, without product gates."""
import argparse
from collections import defaultdict
import csv
import io
import math
from pathlib import Path
import re
import statistics
import subprocess
import sys
import tempfile

import ipbench
import report
import tracks


def quality(rows):
    groups = defaultdict(lambda: defaultdict(dict))
    for r in rows:
        profile, rc, point, name = r["profile"], r["rc"], int(r["point"]), r["engine"]
        if (profile not in ipbench.ENGINES or name not in ipbench.ENGINES[profile]
                or rc not in ("abr", "qp") or point <= 0):
            raise ValueError("unknown control")
        entries = groups[r["clip"], profile, rc][name]
        if point in entries:
            raise ValueError("duplicate point")
        entries[point] = r
        if r["status"] == "BufferExceeded" and rc == "abr" and name in ("wmedia", "wmedia-v1"):
            if any(r[field] for field in ipbench.QUALITY[6:]):
                raise ValueError("unexpected metrics on failure")
            continue
        if (r["status"] != "ok" or not re.fullmatch("[0-9a-f]{64}", r["sha256"])
                or not all(math.isfinite(float(r[k])) for k in ("kbps", "psnr", "ssim", "vmaf"))
                or not float(r["kbps"]) > 0 or not 0 <= int(r["min_qp"]) <= int(r["max_qp"]) <= 51):
            raise ValueError("unverified quality point")
        if rc == "qp":
            if (int(r["min_qp"]) != point or int(r["max_qp"]) != point
                    or r["peak_debt_bits"] or r["first_over"]):
                raise ValueError("incorrect QP")
        else:
            debt = int(r["peak_debt_bits"])
            if (debt < 0 or bool(debt) != bool(r["first_over"])
                    or (debt and (int(r["first_over"]) < 0 or name.startswith("wmedia")))):
                raise ValueError("incorrect debt")
    if not groups:
        raise ValueError("empty comparison")
    for (_, profile, rc), entries in groups.items():
        if set(entries) != set(ipbench.ENGINES[profile]):
            raise ValueError("missing encoder")
        grid = sorted(entries["x264"])
        if any(sorted(points) != grid for points in entries.values()) or not (
                grid == list(ipbench.QPS) if rc == "qp" else
                grid in [tracks.ladder("zero", h) for h in (720, 1080)]):
            raise ValueError("incomplete ladder")
    return groups


def speed(groups, rows):
    by_key = defaultdict(list)
    for r in rows:
        key = (r["clip"], r["profile"], r["rc"])
        if key not in groups:
            raise ValueError("no matching quality curve")
        ref = groups[key][r["engine"]]
        point = int(r["point"])
        if (point != sorted(ref)[2] or not r["sha256"] or r["sha256"] != ref[point]["sha256"]
                or not all(0 < float(r[k]) < math.inf for k in ("fps", "cpu_s_per_s", "rss_mib"))):
            raise ValueError("different or invalid timed point")
        by_key[key].append(r)
    medians = {}
    for key, trials in by_key.items():
        engines = ipbench.ENGINES[key[1]]
        expected = [(i, name) for i, order in enumerate((engines, engines[::-1], engines))
                    for name in order]
        if [(int(r["trial"]), r["engine"]) for r in trials] != expected:
            raise ValueError("incomplete or disordered timing group")
        for name in engines:
            medians[key, name] = [round(statistics.median(float(r[k]) for r in trials
                                                         if r["engine"] == name), 3)
                                  for k in ("fps", "cpu_s_per_s", "rss_mib")]
    return medians


def curves(bd, groups, reference="x264"):
    # Use the same Rust PCHIP integrator as the release comparison. The labels
    # are local to this temporary two-sided projection, never a track input.
    keys = []
    with tempfile.TemporaryDirectory() as tmp:
        table = Path(tmp) / "points.csv"
        with table.open("w") as file:
            out = csv.DictWriter(file, tracks.HEADER)
            out.writeheader()
            for key, data in groups.items():
                if reference not in data:
                    continue
                control = data[reference]
                if any(r["status"] != "ok" for r in control.values()):
                    raise ValueError(f"missing {reference} reference")
                for name, points in data.items():
                    if name == reference or any(r["status"] != "ok" for r in points.values()):
                        continue
                    label = len(keys)
                    keys.append((key, name))
                    for side, entries in (("reference", control), ("wmedia", points)):
                        for p, row in entries.items():
                            out.writerow(dict(mode="ip", clip=label, side=side, pair=0, point=p,
                                              **{k: row[k] for k in ("kbps", "psnr", "ssim", "vmaf")}))
        if not keys:
            raise ValueError(f"no complete comparison against {reference}")
        raw = subprocess.check_output([bd, "--full-precision", table], text=True)
    result = {}
    for row in csv.DictReader(io.StringIO(raw)):
        result[keys[int(row["clip"])]] = [row[k + "_percent"] for k in ("psnr", "ssim", "vmaf")]
    if len(result) != len(keys):
        raise ValueError("incomplete curve output")
    return result


def collect(paths):
    for path in paths:
        yield from report.rows(path)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path, nargs="+")
    parser.add_argument("--timing", type=Path, action="append", default=[])
    parser.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    parser.add_argument("--reference", choices=("x264", "openh264", "rusty-fast", "rusty-balanced"),
                        help="compare directly in supported profiles and label the reference column")
    args = parser.parse_args()
    groups = quality(collect(args.quality))
    time = speed(groups, collect(args.timing))
    reference = args.reference or "x264"
    rates = curves(args.bd, groups, reference)
    out = csv.writer(sys.stdout, lineterminator="\n")
    fields = "clip profile rc engine encoded over_budget psnr_pct ssim_pct vmaf_pct fps cpu_s_per_s rss_mib".split()
    out.writerow(fields + (["reference"] if args.reference else []))
    for key, data in sorted(groups.items()):
        if reference not in data:
            continue
        for name in ipbench.ENGINES[key[1]]:
            points = list(data[name].values())
            failures = sum(r["status"] != "ok" for r in points)
            over = sum(bool(r["first_over"]) for r in points) if key[2] == "abr" else ""
            values = rates.get((key, name), [""] * 3)
            out.writerow([*key, name, len(points) - failures, over,
                          *(round(float(v), 4) if v not in ("", "n/a") else v for v in values),
                          *time.get((key, name), [""] * 3),
                          *([reference] if args.reference else [])])


if __name__ == "__main__":
    main()
