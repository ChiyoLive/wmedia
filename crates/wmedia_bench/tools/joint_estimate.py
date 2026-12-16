"""Exploratory B preview costs for choosing between two P reconstructions."""
import argparse
from pathlib import Path
from statistics import fmean
import tempfile

import joint
import tpl
from gte import ROOT, CLIPS
from gte_report import check, group, read, save, verify_table


def collect(folder):
    joint.require_trial()
    joint.observations(folder)
    runs, data = [], []
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        for name, out, receipt in tpl.controls_for("estimate", Path(tmp)):
            runs.append(receipt)
            data.extend(dict(clip=name, **r) for r in read(out / "estimate.csv"))
    save(folder / "estimate_runs.csv", runs)
    save(folder / "estimate.csv", data)


def choose(base, fine, window):
    # Only P and the candidate predictor enter selection. The actual dependent
    # cost below is for scoring the four decisions after selection.
    dp = round(window["p_delta"]*256)
    choices = {"P": dp < 0, "half_sse": 2*dp + 256*(int(fine["p_sse"])-int(base["p_sse"])) < 0}
    for name in ("z", "t", "edge", "texture"):
        choices[name] = dp + int(fine[name+"_q8"]) - int(base[name+"_q8"]) < 0
    delta = window["p_delta"] + window["b_delta"]
    for name, finer in choices.items():
        yield dict(clip=window["clip"], pts=window["pts"], policy=window["policy"],
                   selection=name, finer=int(finer), gain=(int(choices["P"])-int(finer))*delta)


def score(folder):
    tpl.verify_controls(folder, "estimate_runs.csv")
    _, windows = joint.observations(folder)
    estimates = group(read(folder / "estimate.csv"), "clip", "pts", "structural", "p_qp")
    candidates = group(read(folder / "groups.csv"), "clip", "pts", "structural", "p_qp")
    check(set(estimates) == set(candidates), "estimate coverage")
    for key, rows in estimates.items():
        row, = rows
        check(all(row[k] == candidates[key][0][k] for k in ("p_bits", "p_sse")), ("P mismatch", key))
        check(all(int(row[k]) >= 0 for k in ("p_ns", "z_ns", "t_ns", "weights_ns",
                                                  "z_q8", "t_q8", "edge_q8", "texture_q8")), key)
    for window in windows:
        key = window["clip"], window["pts"], "16" if "S" in window["policy"] else "0"
        base, fine = (estimates[(*key, str(q))][0] for q in (window["qp"], window["qp"]-1))
        yield from choose(base, fine, window)


def summarize(rows):
    for (policy, selection), data in group(rows, "policy", "selection").items():
        means = {name: fmean(r["gain"] for r in data if r["clip"] == name) for name in CLIPS}
        yield dict(policy=policy, selection=selection, **means, mean=fmean(means.values()),
                   wins=sum(r["gain"] > 0 for r in data), losses=sum(r["gain"] < 0 for r in data))


def report(folder, *, write=False):
    rows = list(score(folder))
    summary = list(summarize(rows))
    verify_table(folder / "choices.csv", rows, write)
    verify_table(folder / "estimate_scores.csv", summary, write)
    baseline = {r["selection"]: r for r in summary if r["policy"] == "C"}
    for model in ("z", "t"):
        def beats(k):
            return baseline[model][k] > max(baseline["P"][k], baseline["half_sse"][k])
        wins = sum(beats(k) for k in CLIPS)
        print(model, wins, "follow up", wins >= 3 and beats("mean"))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--collect", type=Path, help="existing joint replay directory")
    mode.add_argument("--audit", type=Path, default=joint.RESULTS)
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
    report(args.collect or args.audit, write=bool(args.collect))
