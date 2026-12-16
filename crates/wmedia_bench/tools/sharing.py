"""GTE-3. Replay reference restrictions or audit the archived B picture experiment."""
import argparse
from pathlib import Path
from statistics import fmean

import tpl
from gte import ROOT, CLIPS
from gte_report import (ARCHIVE, audit, check, clears, decision, group, predict, read, save,
                        spearman, top, verify_table)

RESULTS = ARCHIVE.parent / "sharing"


def coverage(manifest):
    for (pts,), samples in group(manifest, "pts").items():
        count = int(pts) + 3 - int(samples[0]["idr"])
        check(3 < count <= 60 and int(samples[0]["preview"]) >= 2, pts)
        yield pts, count * (2 + 2 * len(samples))


def collect(folder):
    folder.mkdir(parents=True, exist_ok=False)
    runs, data = [], []
    for name, out, receipt in tpl.controls_for("sharing", ROOT / "target/gte3"):
        log = (out / "sharing.log").read_text().splitlines()
        counts = list(coverage(read(out / "manifest.csv")))
        check(len(counts) == 8, name)
        for pts, pictures in counts:
            check(log.count(f"verified sharing {pts} pictures={pictures}") == 1, (name, pts))
        runs.append(dict(receipt, verified_pictures=sum(n for _, n in counts)))
        data.extend(dict(clip=name, **r) for r in read(out / "sharing.csv"))
    save(folder / "runs.csv", runs)
    save(folder / "observations.csv", data)


S = ("past_sad", "future_sad", "blend_sad", "target")
G = (*S, "correlation")
MODELS = (("T", tpl.T), ("S", S), ("G", G))
CONTROLS = ("mean", "A", "T", "sad", "S")
POLICIES = (*CONTROLS[1:], "G", "oracle")


def gains(row, anchor_qp):
    qp, price = int(row["qp"]), int(row["price_q8"])
    check(0 <= qp <= 51 and qp == anchor_qp and
          price == [14, 17, 22][qp % 3] << (qp // 3), ("price", row))
    costs = []
    for policy in ("past", "future", "both"):
        bits, sse = int(row[f"{policy}_bits"]), int(row[f"{policy}_sse"])
        check(bits > 0 and bits % 8 == 0 and 0 <= sse <= 1920*1080*3//2*255**2, row)
        costs.append(sse * 256 + price * bits)
    past, future, both = costs
    return dict(net=(past-both)/256, add_past=(future-both)/256,
                over_best=(min(past, future)-both)/256)


def samples(folder):
    baseline = audit(ARCHIVE)
    tpl.verify_runs(tpl.RESULTS, baseline)
    tpl.join(baseline, read(tpl.RESULTS / "features.csv"))
    observations = read(folder / "observations.csv")
    records = group(observations, "clip", "pts", "block")
    controls = group(read(ARCHIVE / "control.csv"), "clip", "pts")
    runs = group(read(folder / "runs.csv"), "clip")
    tpl.verify_controls(folder)
    for (name,), rows in group(baseline, "clip").items():
        run, = runs.pop((name,))
        check(int(run["verified_pictures"]) == sum(n for _, n in coverage(rows)), name)
    labels = []
    for r in baseline:
        key = r["clip"], r["pts"], r["block"]
        found = records.pop(key, [])
        check(len(found) == 1, ("missing or duplicate observation", key))
        obs = found[0]
        control, = controls[key[:2]]
        # Only the pre-existing descriptors of the P anchor transfer to this task.
        sample = {k: r[k] for k in ("clip", "pts", "block", *tpl.T)}
        sample.update(gains(obs, int(control["qp"])))
        p, f, blend, target = (int(obs[k]) for k in S)
        check(0 <= min(p, f, blend) and max(p, f, blend) <= 256*255 and
              0 <= target <= 51 and int(obs["feature_ns"]) >= 0, key)
        check(-1 <= float(obs["correlation"]) <= 1, ("correlation", key))
        sample.update({k: obs[k] for k in G})
        sample["sad"] = p - min(p, f, blend)
        labels.append(sample)
    check(not records and not runs, "unexpected GTE-3 rows")
    for key, rows in group(observations, "clip", "pts").items():
        check(len({(r["both_bits"], r["both_sse"]) for r in rows}) == 1, ("control B", key))
    return labels


def summarize(labels):
    windows, scores, subsets = [], [], []
    for (name, pts), rows in group(labels, "clip", "pts").items():
        window = dict(clip=name, pts=pts, mean=fmean(r["net"] for r in rows))
        for policy in POLICIES:
            selected = top(rows, policy)
            window[policy] = fmean(r["net"] for r in selected)
            window[f"{policy}_blocks"] = " ".join(r["block"] for r in selected)
        window["G_minus_S"] = window["G"] - window["S"]
        window["G_regret"] = window["oracle"] - window["G"]
        windows.append(window)
    for name in CLIPS:
        rows = [r for r in labels if r["clip"] == name]
        choices = [w for w in windows if w["clip"] == name]
        score = dict(clip=name)
        for p in ("mean", *POLICIES):
            score[p] = fmean(w[p] for w in choices)
            if p not in ("mean", "oracle"):
                score[f"{p}_rho"] = spearman(rows, p)
        score["G_minus_S"] = score["G"] - score["S"]
        score["G_regret"] = score["oracle"] - score["G"]
        score["win"] = clears(score, "G", CONTROLS)
        scores.append(score)
        for subset in ("all", "unlinked", "linked"):
            selected = [r for r in rows if subset == "all" or
                        (int(r["refs"]) == 0) == (subset == "unlinked")]
            row = dict(clip=name, subset=subset, probes=len(selected))
            for k in ("net", "add_past", "over_best"):
                values = [r[k] for r in selected]
                row[k] = fmean(values) if values else None
                row[f"{k}_positive"] = sum(v > 0 for v in values)
                row[f"{k}_zero"] = values.count(0)
                row[f"{k}_negative"] = sum(v < 0 for v in values)
            subsets.append(row)
    return windows, scores, subsets


def report(folder, *, write=False):
    labels = samples(folder)
    models = predict(labels, MODELS)
    windows, scores, subsets = summarize(labels)
    result = decision(scores, "G", CONTROLS)
    probes = [{k: r[k] for k in ("clip", "pts", "block", "refs", "net",
                                  "add_past", "over_best", *POLICIES[:-1])} for r in labels]
    for file, rows in (("probes", probes), ("models", models), ("windows", windows),
                       ("scores", scores), ("subsets", subsets), ("decision", [result])):
        verify_table(folder / f"{file}.csv", rows, write)
    print(result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--collect", type=Path, help="collect and score in a fresh directory")
    action.add_argument("--audit", type=Path, default=RESULTS, help="verify saved results offline")
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
        report(args.collect, write=True)
    else:
        report(args.audit)
