"""GTE-6 matched B decisions and two-picture hindsight bound."""
import argparse
from pathlib import Path
from statistics import fmean
import tempfile

import sharing
import tpl
from gte import ROOT, CLIPS
from gte_report import ARCHIVE, check, group, read, save, verify_table

RESULTS = ARCHIVE.parent / "joint"


def pictures(manifest):
    for (pts,), rows in group(manifest, "pts").items():
        count = int(pts) + 3 - int(rows[0]["idr"])
        # Two structural weights × two P QPs × (baseline, D, baseline repeat).
        yield pts, count * (12 + len(rows))


def require_trial():
    check("fn estimates(" in (ROOT / "crates/wmedia_h264_enc/src/gte/sharing.rs").read_text(),
          "apply the GTE-6 trial patch to a clean results checkout before collection")


def collect(folder):
    require_trial()
    folder.mkdir(parents=True, exist_ok=False)
    runs, probes, groups = [], [], []
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        for name, out, receipt in tpl.controls_for("joint", Path(tmp)):
            log = (out / "joint.log").read_text().splitlines()
            windows = list(pictures(read(out / "manifest.csv")))
            for pts, count in windows:
                check(log.count(f"verified joint {pts} pictures={count}") == 1, (name, pts))
            runs.append(dict(receipt, verified_pictures=sum(n for _, n in windows)))
            probes.extend(dict(clip=name, **r) for r in read(out / "directions.csv"))
            groups.extend(dict(clip=name, **r) for r in read(out / "groups.csv"))
    save(folder / "runs.csv", runs)
    save(folder / "directions.csv", probes)
    save(folder / "groups.csv", groups)


def cost(row, prefix, price):
    bits, sse = (int(row[f"{prefix}_{k}"]) for k in ("bits", "sse"))
    check(bits > 0 and bits % 8 == 0 and 0 <= sse <= 1920*1080*3//2*255**2, row)
    return sse*256 + bits*price


def direction(sample, old):
    price = int(old["price_q8"])
    base = cost(sample, "base", price)
    check(all(sample["base_" + k] == old["both_" + k] for k in ("bits", "sse")),
          ("R3 baseline", sample))
    original, *choices = [int(sample[k + "_q16"]) for k in ("base", "past", "future", "blend")]
    check(original in choices and 0 <= min(choices) <= max(choices) < 2**64-1, sample)
    gain = (base - cost(sample, "d", price))/256
    if original == min(choices):
        check(all(sample["base_" + k] == sample["d_" + k] for k in ("bits", "sse")),
              ("changed without a local win", sample))
    single = min(cost(old, p, price) for p in ("past", "future"))
    return dict(clip=old["clip"], pts=old["pts"], block=old["block"], qp=int(old["qp"]),
                local=(original-min(choices))/65536, gain=gain,
                over_best=(single-base)/256, new_over_best=(single-base)/256+gain)


def pair(base, fine):
    price = int(base["price_q8"])
    dp, db = (cost(fine, k, price)-cost(base, k, price) for k in ("p", "b"))
    # Charge each picture once even when the P and B winners disagree.
    p = int(dp < 0)
    half = int(2*dp + db < 0)
    joint = int(dp + db < 0)
    return dict(p_delta=dp/256, b_delta=db/256, local=p, half=half, joint=joint,
                gain=(p-joint)*(dp+db)/256, half_gain=(p-half)*(dp+db)/256)


def observations(folder):
    tpl.verify_controls(folder)
    manifest = group(read(ARCHIVE / "manifest.csv"), "clip")
    for r in read(folder / "runs.csv"):
        check(int(r["verified_pictures"]) == sum(n for _, n in pictures(manifest[r["clip"],])), r)
    # Check both the coordinates and the stored R3 baselines before joining.
    sharing.samples(sharing.RESULTS)
    old = read(sharing.RESULTS / "observations.csv")
    data = group(read(folder / "directions.csv"), "clip", "pts", "block")
    probes = []
    for r in old:
        key = r["clip"], r["pts"], r["block"]
        rows = data.pop(key, [])
        check(len(rows) == 1, key)
        probes.append(direction(rows[0], r))
    check(not data, "extra directions")
    records = group(read(folder / "groups.csv"), "clip", "pts", "structural", "direction", "p_qp")
    windows = []
    for (name, pts), rows in group(old, "clip", "pts").items():
        r = rows[0]
        qp, price = int(r["qp"]), int(r["price_q8"])
        for s in (0, 16):
            by_d = []
            for d in (0, 1):
                candidates = []
                for q in (qp, qp-1):
                    key = name, pts, str(s), str(d), str(q)
                    found = records.pop(key, [])
                    check(len(found) == 1, key)
                    candidate = found[0]
                    check(int(candidate["qp"]) == qp and int(candidate["price_q8"]) == price, key)
                    candidates.append(candidate)
                base, fine = candidates
                if not s and not d:
                    check(all(base["b_" + k] == r["both_" + k] for k in ("bits", "sse")), key)
                by_d.append(candidates)
                policy = {(0, 0): "C", (0, 1): "D", (16, 0): "S", (16, 1): "SD"}[s, d]
                b_gain = (cost(by_d[0][0], "b", price)-cost(base, "b", price))/256
                windows.append(dict(clip=name, pts=pts, qp=qp, policy=policy,
                                    b_bits=int(base["b_bits"]), b_sse=int(base["b_sse"]),
                                    direction_gain=b_gain, **pair(base, fine)))
            for off, on in zip(*by_d, strict=True):
                check(all(off[k] == on[k] for k in ("p_bits", "p_sse")), ("P changed with D", off))
    check(not records, "unexpected groups")
    return probes, windows


def breakdown(probes):
    samples = {name: [r for r in probes if r["clip"] == name] for name in CLIPS}
    samples.update(all=probes, qp48plus=[r for r in probes if r["qp"] >= 48],
                   r3_loss=[r for r in probes if r["over_best"] < 0])
    for label, rows in samples.items():
        yield dict(sample=label, n=len(rows), changed=sum(r["local"] > 0 for r in rows),
                   won=sum(r["gain"] > 0 for r in rows), lost=sum(r["gain"] < 0 for r in rows),
                   below_single=sum(r["new_over_best"] < 0 for r in rows),
                   gain=fmean(r["gain"] for r in rows), over_best=fmean(r["new_over_best"] for r in rows))


def summary(windows):
    for (policy,), rows in group(windows, "policy").items():
        for name in (*CLIPS, "all"):
            subset = [r for r in rows if name == "all" or r["clip"] == name]
            yield dict(policy=policy, clip=name, n=len(subset),
                       b_bits=sum(r["b_bits"] for r in subset),
                       b_sse=sum(r["b_sse"] for r in subset),
                       direction_wins=sum(r["direction_gain"] > 0 for r in subset),
                       direction_gain=fmean(r["direction_gain"] for r in subset),
                       finer_local=sum(r["local"] for r in subset),
                       finer_joint=sum(r["joint"] for r in subset),
                       switched=sum(r["local"] != r["joint"] for r in subset),
                       gain=fmean(r["gain"] for r in subset),
                       half_gain=fmean(r["half_gain"] for r in subset))


def report(folder, *, write=False):
    probes, windows = observations(folder)
    for file, rows in (("probes", probes), ("windows", windows),
                       ("direction_scores", list(breakdown(probes))),
                       ("group_scores", list(summary(windows)))):
        verify_table(folder / f"{file}.csv", rows, write)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--collect", type=Path)
    mode.add_argument("--audit", type=Path, default=RESULTS)
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
    report(args.collect or args.audit, write=bool(args.collect))
