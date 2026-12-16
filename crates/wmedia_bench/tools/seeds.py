"""Compare GTE-4 motion proposals on matched Live P search states."""
import argparse
from pathlib import Path
from statistics import fmean

import tpl
from gte import CLIPS, ROOT
from gte_report import ARCHIVE, audit, check, group, read, save, verify_table

RESULTS = ARCHIVE.parent / "seeds"
POLICIES = ("C", "T", "G", "M", "L")
BUDGET = 24


def anchors():
    manifest = group(read(ARCHIVE / "manifest.csv"), "clip", "pts")
    past = {}
    for r in read(ARCHIVE / "pictures.csv"):
        if r["anchor"] == r["pts"]:
            key = r["clip"], r["pts"]
            check(past.setdefault(key, r["past"]) == r["past"], key)
    check(manifest.keys() == past.keys(), "anchor coverage")
    for key, probes in manifest.items():
        r = probes[0]
        yield key, probes, past[key], int(r["decode"]) + 1 - int(r["idr"])


def collect(folder):
    folder.mkdir(parents=True, exist_ok=False)
    runs, observations, timings = [], [], []
    for name, out, receipt in tpl.controls_for("seeds", ROOT / "target/gte4"):
        log = (out / "seeds.log").read_text().splitlines()
        verified = 0
        for (clip, pts), _, ref, count in anchors():
            if clip == name:
                check(log.count(f"verified seeds {pts} reference={ref} prefix={count}") == 1, (name, pts))
                verified += count
        runs.append(dict(receipt, prefix_pictures=verified))
        observations.extend(dict(clip=name, **r) for r in read(out / "seeds.csv"))
        timings.extend(dict(clip=name, **r) for r in read(out / "timings.csv"))
    save(folder / "runs.csv", runs)
    save(folder / "observations.csv", observations)
    save(folder / "timings.csv", timings)


def positions(original):
    remaining = [i for i in range(120*67) if i not in original]
    extra = [remaining[(2*i+1)*len(remaining)//256] for i in range(128)]
    return sorted([*original, *extra])


def bounds(block):
    # The 1080p control references have 1088 coded rows, including padding.
    # All slice halos cover the entire 48-pixel integer radius.
    x, y = block % 120 * 16, block // 120 * 16
    return [(max(-48, -v), min(48, end-16-v)) for v, end in ((x, 1920), (y, 1088))]


def verify_sample(row, block, ref, targets):
    check(None not in row and None not in row.values(), "malformed sample")
    check(row["reference"] == ref and 0 <= int(row["target"]) <= 51 and
          (block not in targets or row["target"] == targets[block]), ("reference/target", row))
    if row["early"] == "1":
        fixed = {"clip", "pts", "reference", "block", "target", "early"}
        check(all(not v for k, v in row.items() if k not in fixed), ("early skip", block))
        return
    check(row["early"] == "0" and row["difficult"] in ("0", "1"), row)
    box = bounds(block)
    width, height = [hi-lo+1 for lo, hi in box]
    check(int(row["legal"]) == width*height and int(row["oracle"]) >= 0 and
          min(int(row[k]) for k in ("search_ns", "exhaustive_ns")) >= 0, ("bounds", row))
    check(not row["C_seed"] and row["C_offered"] == "0", row)
    for p in POLICIES:
        check(int(row[f"{p}_visits"]) == BUDGET and
              int(row[f"{p}_cost"]) >= int(row["oracle"]), ("budget or oracle", row))
        check(all(lo <= int(row[f"{p}_{axis}"]) <= hi
                  for axis, (lo, hi) in zip("xy", box)), ("illegal winner", row))
        seed = list(map(int, row[f"{p}_seed"].split()))
        check(len(seed) in (0, 2), row)
        offered = row[f"{p}_offered"]
        if offered == "1":
            check(row["difficult"] == "1" and seed and any(seed) and
                  all(lo <= v <= hi for v, (lo, hi) in zip(seed, box)), ("invalid seed", row))
        else:
            check(offered == "0" and all(row[f"{p}_{k}"] == row[f"C_{k}"]
                                         for k in ("x", "y", "cost")), ("fallback", row))


def verify(folder):
    audit(ARCHIVE)
    tpl.verify_controls(folder)
    expected = dict.fromkeys(CLIPS, 0)
    observations = group(read(folder / "observations.csv"), "clip", "pts")
    timings = group(read(folder / "timings.csv"), "clip", "pts")
    data = []
    for key, probes, ref, prefix in anchors():
        expected[key[0]] += prefix
        timing, = timings.pop(key)
        check(0 <= int(timing["paths"]) <= 120*68 and int(timing["field_bytes"]) > 0 and
              all(int(timing[k]) >= 0 for k in
                  ("path_ns", "global_ns", "neighbor_ns", "median_ns", "fit_ns")), key)
        targets = {int(r["block"]): r["target"] for r in probes}
        rows = observations.pop(key)
        check([int(r["block"]) for r in rows] == positions(targets), ("sampling", key))
        for row in rows:
            verify_sample(row, int(row["block"]), ref, targets)
            row["panel"] = "original" if int(row["block"]) in targets else "additional"
        check(len({r["G_seed"] for r in rows if r["early"] == "0"}) == 1,
              ("global translation", key))
        data.extend(rows)
    check(not observations and not timings and len(data) == 4608, "GTE-4 coverage")
    for run in read(folder / "runs.csv"):
        check(expected[run["clip"]] == int(run["prefix_pictures"]), run)
    return data


def summarize(rows):
    active = [r for r in rows if r["early"] == "0"]
    check(active, "no motion searches in anchor")
    result = dict(early=len(rows)-len(active), searched=len(active),
                  difficult=sum(int(r["difficult"]) for r in active))
    for p in POLICIES:
        gaps = [int(r[f"{p}_cost"]) - int(r["oracle"]) for r in active]
        result[f"{p}_hit"] = gaps.count(0)/len(active)
        result[f"{p}_gap"] = fmean(gaps)
        result[f"{p}_valid"] = sum(bool(r[f"{p}_seed"]) for r in active)
        result[f"{p}_offered"] = sum(int(r[f"{p}_offered"]) for r in active)
        diffs = [int(r[f"{p}_cost"]) - int(r["C_cost"]) for r in active]
        result[f"{p}_wins"] = sum(x < 0 for x in diffs)
        result[f"{p}_losses"] = sum(x > 0 for x in diffs)
    return result


def aggregate(rows):
    return {k: (fmean if k.endswith(("_hit", "_gap")) else sum)(r[k] for r in rows)
            for k in rows[0] if k not in ("clip", "pts", "win")}


def clears(row):
    return all(row["L_hit"] > row[f"{p}_hit"] and row["L_gap"] <= row[f"{p}_gap"]
               for p in POLICIES[:-1])


def report(folder, *, write=False):
    data = verify(folder)
    panels = [dict(panel=name, **summarize(rows))
              for (name,), rows in group(data, "panel").items()]
    windows = [dict(clip=name, pts=pts, **summarize(rows))
               for (name, pts), rows in group(data, "clip", "pts").items()]
    scores = []
    for name in CLIPS:
        row = aggregate([w for w in windows if w["clip"] == name])
        scores.append(dict(clip=name, **row, win=clears(row)))
    result = aggregate(scores)
    result["wins"] = sum(r["win"] for r in scores)
    result["advance"] = result["wins"] >= 3 and clears(result)
    for filename, rows in (("windows", windows), ("scores", scores), ("panels", panels),
                           ("decision", [result])):
        verify_table(folder / f"{filename}.csv", rows, write)
    print(result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--collect", type=Path, help="collect and score into a fresh directory")
    action.add_argument("--audit", type=Path, default=RESULTS, help="verify archived scores offline")
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
        report(args.collect, write=True)
    else:
        report(args.audit)
