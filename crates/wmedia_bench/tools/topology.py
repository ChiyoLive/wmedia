"""GTE-6.1. Audit one-B scheduling, paired topology trials and Live packet credit."""
import argparse
import csv
import gzip
import hashlib
from math import isfinite
import os
from pathlib import Path
from statistics import fmean, median
import subprocess
import tempfile
from unittest.mock import patch

from corpus import digest
from gte import CLIPS, ROOT, inputs
from gte_report import ARCHIVE, check, group, read, save, verify_table
import joint_live as live
import tpl
import tracks

RESULTS = ARCHIVE.parent / "topology"
WORK = ROOT / "target/gte61"
GATES = "pts qp ceiling credit floor left right pp bp idr flash cut boundary".split()
ATTEMPTS = "pts credit nominal qp limit overhead stage payload".split()


def trace(folder, binary, label):
    folder.mkdir(parents=True, exist_ok=True)
    originals = {(r["clip"], int(r["point"])): r for r in read(live.RESULTS / "quality.csv")
                 if r["policy"] == "C"}
    gates, attempts, packets, runs = [], [], [], []
    for name, row, source in inputs():
        for point in live.GRID:
            if label == "retry" and (name, point) != ("exvs", live.GRID[0]):
                continue
            meta = dict(clip=name, point=point)
            with tempfile.TemporaryDirectory() as tmp:
                cwd = Path(tmp)
                cmd = [binary, "--track", "live", "aq-tree-b-rdo-angles", str(point),
                       "1920x1080@"+row["fps"], row["frame_count"], source]
                proc = subprocess.run(cmd, cwd=cwd, capture_output=True, text=True)
                failed = proc.returncode != 0
                check(not failed or proc.stderr.strip().endswith("Error: BufferExceeded"), proc.stderr[-200:])
                for line in proc.stderr.splitlines():
                    kind, *fields = line.split(",")
                    if kind == "gate":
                        gates.append(dict(meta, **dict(zip(GATES, fields, strict=True))))
                    if kind == "attempt":
                        attempts.append(dict(meta, **dict(zip(ATTEMPTS, fields, strict=True))))
                data = read(cwd / "latency.csv")
                tracks.check_live_budget(data, point, int(row["fps"]))
                sha = digest(cwd / "stream.264")
                check(sum(int(r["packet_bytes"]) for r in data) == (cwd / "stream.264").stat().st_size, meta)
                if label == "control":
                    old = originals[name, point]
                    check(bool(old["error"]) == failed and (failed or sha == old["sha256"]), meta)
                fields = ("frame", "pts", "dts", "idr", "packet_bytes", "slice_qp")
                for r in data:
                    packets.append(dict(meta, **{k: r[k] for k in fields}))
                if label == "retry":
                    size = sum(int(r["packet_bytes"]) for r in data[:31])
                    with (cwd / "stream.264").open("rb") as stream:
                        meta["prefix_sha256"] = hashlib.sha256(stream.read(size)).hexdigest()
                runs.append(dict(meta, fps=row["fps"], frames=row["frame_count"], accepted=len(data),
                                 sha256=sha, failed=int(failed)))
                print(label, name, point, len(data), flush=True)
    for file, rows in (("gates", gates), ("attempts", attempts), ("packets", packets), ("runs", runs)):
        save(folder / f"{label}_{file}.csv", rows)


def replay(folder):
    pairs, receipts = [], []
    with tempfile.TemporaryDirectory(dir=ROOT / "target") as tmp:
        for name, out, receipt in tpl.controls_for("topology", Path(tmp)):
            log = (out / "topology.log").read_text().splitlines()
            count = 0
            for (pts,), rows in group(read(out / "manifest.csv"), "pts").items():
                pictures = 3*(int(pts)+3-int(rows[0]["idr"]))
                check(log.count(f"verified topology {pts} pictures={pictures}") == 1, (name, pts))
                count += pictures
            receipts.append(dict(receipt, verified_pictures=count))
            pairs.extend(dict(clip=name, **r) for r in read(out / "pairs.csv"))
    save(folder / "runs.csv", receipts)
    save(folder / "pairs.csv", pairs)


def curves(folder, trial):
    # An identical Annex B stream deterministically decodes to the verified R6 pixels.
    controls = {(r["clip"], r["point"]): r for r in read(live.RESULTS / "quality.csv")
                if r["policy"] == "C"}
    runs = {(r["clip"], r["point"]): r for r in read(folder / "path_runs.csv")}
    rows = []
    with patch.object(live, "CONTROL", trial):
        for name, row, source in inputs():
            for rate in live.GRID:
                key = name, str(rate)
                old, run = controls[key], runs[key]
                if run["failed"] == "0" and old["sha256"] == run["sha256"]:
                    result = dict(old, evidence="identical")
                else:
                    print("verify", *key, flush=True)
                    data = live.quality("C", source, rate, int(row["fps"]), int(row["frame_count"]), {})
                    result = dict(zip(live.QUALITY, data, strict=True), evidence="encoded")
                    check(bool(result["error"]) == bool(int(run["failed"])), key)
                    check(result["error"] or result["sha256"] == run["sha256"], key)
                result["policy"] = "path"
                rows.append(result)
    save(folder / "quality.csv", rows)


def speed(folder):
    from seed_live import FIELDS
    with (folder / "speed.csv").open("w", newline="") as out:
        writer = csv.writer(out, lineterminator="\n")
        writer.writerow(FIELDS)
        args = live.config("screen", "C")
        for name, r, source in inputs():
            for pair in range(2):
                for label in (("control", "path") if not pair else ("path", "control")):
                    args.encoder = WORK / label
                    row = tracks.measure(args, source, 1080, 8_000_000, True, pair,
                                         fps=int(r["fps"]), frames=int(r["frame_count"]))
                    writer.writerow(["screen", label, *row])
                    out.flush()


def recovery(folder):
    """Encode the whole grid with the production retry. Compare early skip at the failed point."""
    rows = []
    with patch.object(live, "CONTROL", WORK / "recovery"):
        for name, row, source in inputs():
            for point in live.GRID:
                for policy, option in (("retry", "25,46,96,retry"), ("early", "25,46,96")):
                    if policy == "early" and (name, point) != ("exvs", live.GRID[0]):
                        continue
                    print(policy, name, point, flush=True)
                    with patch.dict(os.environ, WMEDIA_BENCH_VBV_SKIP=option):
                        data = live.quality("C", source, point, int(row["fps"]), int(row["frame_count"]), {})
                    rows.append(dict(zip(live.QUALITY, data, strict=True), policy=policy))
                    save(folder / "recovery.csv", rows)


def prefers_bp(row):
    return min(int(row["left"]), int(row["right"])) > 0 and int(row["bp"]) < int(row["pp"])


def pair_scores(folder):
    anchors = group(read(ARCHIVE / "manifest.csv"), "clip", "pts")
    baseline = group([r for r in read(live.RESULTS / "groups.csv")
                      if r["direction"] == r["structural"] == "0" and r["qp"] == r["p_qp"]],
                     "clip", "pts")
    pairs = group(read(folder / "pairs.csv"), "clip", "pts")
    check(len(anchors) == 32 and anchors.keys() == pairs.keys() == baseline.keys(), "anchor set")
    receipts = group(read(folder / "runs.csv"), "clip")
    for old in read(ARCHIVE / "runs.csv"):
        name = old["clip"]
        run, = receipts.pop((name,))
        pictures = sum(3*(int(pts)+3-int(rows[0]["idr"]))
                       for (clip, pts), rows in anchors.items() if clip == name)
        check(all(run[k] == old[k] for k in ("fps", "input_sha256", "stream_sha256", "recon_sha256"))
              and run["decoded_sha256"] == old["recon_sha256"]
              and int(run["verified_pictures"]) == pictures, name)
    check(not receipts, "extra replay")
    observations = []
    for key, rows in pairs.items():
        old, = baseline[key]
        pp, bp, high = rows
        check([r["path"] for r in rows] == ["PP", "BP", "BP9"], key)
        check(all(r[k] == old[k] for r in rows for k in ("qp", "price_q8")), key)
        check(all(r[k] == pp[k] for r in rows for k in ("left", "right", "pp", "bp")), key)
        qp = int(pp["qp"])
        check(pp["mid_qp"] == bp["mid_qp"] == pp["qp"] and int(high["mid_qp"]) == min(51, qp+9), key)
        for k in ("bits", "sse"):
            check(bp["mid_"+k] == old["b_"+k] and bp["end_"+k] == high["end_"+k] == old["p_"+k], key)
        # Positive savings favor BP. Both pictures pay the same price.
        def cost(r):
            return (int(r["mid_sse"]) + int(r["end_sse"]) +
                    (int(r["mid_bits"]) + int(r["end_bits"])) * int(r["price_q8"]) / 256)
        for r in (bp, high):
            delta = cost(pp) - cost(r)
            for policy, choose in (("PP", False), ("always", True), ("preview", prefers_bp(pp))):
                observations.append(dict(clip=pp["clip"], branch=r["path"], policy=policy,
                                         chosen=int(choose), wins=int(delta > 0),
                                         savings=delta * choose, regret=max(0, delta)-delta*choose))
    scores = []
    for (clip, branch, policy), data in group(observations, "clip", "branch", "policy").items():
        scores.append(dict(clip=clip, branch=branch, policy=policy, windows=len(data),
                           chosen=sum(r["chosen"] for r in data), wins=sum(r["wins"] for r in data),
                           savings=sum(r["savings"] for r in data), mean_regret=fmean(r["regret"] for r in data)))
    return scores


def audit_run(policy, run, gates, attempts, packets, quality):
    key = policy, run["clip"], run["point"]
    point, fps, frames, accepted, failed = (int(run[k]) for k in ("point", "fps", "frames", "accepted", "failed"))
    check(failed in (0, 1) and accepted == len(packets) and failed == int(bool(quality["error"])), key)
    check(accepted == (31 if failed else frames), key)
    if not failed:
        check(run["sha256"] == quality["sha256"], key)
        check(sum(int(r["packet_bytes"]) for r in packets)*8*fps/(frames*1000) == float(quality["kbps"]), key)
    counts = dict(boundary=0, qp=0, credit=0, motion=0, qp_only=0, credit_only=0, motion_only=0, b=0)
    order = []
    for g in gates:
        pts = len(order)
        check(int(g["pts"]) == pts, key)
        boundary = int(g["boundary"])
        check(boundary or not any(int(g[k]) for k in ("idr", "flash", "cut")), key)
        check(pts == accepted or packets[pts]["idr"] == ("true" if int(g["idr"]) else "false"), key)
        if boundary:
            counts["boundary"] += 1
            order.append((pts, g))
            continue
        blocked = dict(qp=int(g["qp"]) > int(g["ceiling"]), credit=2*int(g["credit"]) < point,
                       motion=not prefers_bp(g) if policy == "path" else
                       min(int(g["left"]), int(g["right"])) <= int(g["floor"]))
        for name, value in blocked.items():
            counts[name] += value
            counts[name+"_only"] += value and sum(blocked.values()) == 1
        if not any(blocked.values()):
            counts["b"] += 1
            order.extend(((pts+1, g), (pts, None)))
        else:
            order.append((pts, g))
    check(len(order) == accepted + failed and (failed or counts["b"] == int(quality["b_frames"])), key)
    trials = group(attempts, "pts")
    check(list(trials) == [(str(pts),) for pts, _ in order], (key, "attempt order"))
    credit, fraction = point, 0
    for i, (pts, gate) in enumerate(order):
        if gate:
            check(credit == int(gate["credit"]), (key, i, "gate"))
        rows = trials.pop((str(pts),))
        for r in rows:
            check(credit == int(r["credit"]) and int(r["limit"]) == max(0, credit//8-int(r["overhead"])),
                  (key, i, "budget"))
        qps = [int(r["qp"]) for r in rows]
        check(all(0 <= qp <= 51 for qp in qps), (key, i, qps))
        if policy == "retry" and pts == 31:
            check(qps == [50, 51, 51] and all(int(a["payload"]) > int(a["limit"]) for a in rows[:2]), key)
        else:
            check(all(a < b <= 51 for a, b in zip(qps, qps[1:])), (key, i, qps))
        last = rows[-1]
        if i == accepted:
            check(qps == [50, 51] and int(last["payload"]) > int(last["limit"]), key)
            continue
        p = packets[i]
        check((int(p["frame"]), int(p["pts"]), int(p["dts"])) == (i, pts, i-1), (key, i, pts))
        size = int(p["packet_bytes"])
        check(last["stage"] == "complete" and last["qp"] == p["slice_qp"]
              and int(last["overhead"])+int(last["payload"]) <= size <= credit//8, (key, i))
        refill, fraction = divmod(point + fraction, fps)
        credit = min(point, credit-size*8+refill)
    check(not trials, key)
    if policy == "retry":
        check([int(p["pts"]) for p in packets if p["idr"] == "true"] == [0, 60], key)
    return dict(policy=policy, clip=run["clip"], point=point, heads=len(gates), **counts,
                attempts=len(attempts), accepted=accepted, failed=failed)


def trace_rows(folder, label, kind, write):
    path = folder / f"{label}_{kind}.csv"
    archive = path.with_suffix(".csv.gz")
    if write:
        archive.write_bytes(gzip.compress(path.read_bytes(), mtime=0))
    with gzip.open(archive, "rt", newline="") as f:
        return group(list(csv.DictReader(f)), "clip", "point")


def audit(folder, write=False):
    verify_table(folder / "pair_scores.csv", pair_scores(folder), write)
    grid = {(name, rate) for name in CLIPS for rate in live.GRID}
    controls = [r for r in read(live.RESULTS / "quality.csv")
                if r["policy"] == "C" and int(r["point"]) in live.GRID]
    quality = controls + read(folder / "quality.csv") + read(folder / "recovery.csv")
    index = {(r["clip"], r["policy"], int(r["point"])): r for r in quality}
    check(len(index) == len(quality) == len(grid)*3 + 1, "quality rows")
    for name, point in grid:
        old, trial, retry = (index[name, p, point] for p in ("C", "path", "retry"))
        identical = bool(old["sha256"]) and trial["sha256"] == old["sha256"]
        check(trial["evidence"] == ("identical" if identical else "encoded"), (name, point))
        for row in (retry, trial):
            if not row["error"]:
                check(all(isfinite(float(row[k])) for k in ("kbps", *live.METRICS))
                      and all(len(row[k]) == 64 for k in ("sha256", "recon_sha256")), (name, point))
        if old["error"]:
            early = index[name, "early", point]
            check(old["error"] == "BufferExceeded" and not retry["error"] and not early["error"]
                  and all(isfinite(float(early[k])) for k in ("kbps", *live.METRICS))
                  and len(early["sha256"]) == len(early["recon_sha256"]) == 64, "recovery")
        else:
            for row in ([retry, trial] if identical else [retry]):
                check(all(row[k] == old[k] for k in live.QUALITY if k != "policy"), (name, point, row))
    totals = []
    cadences = {r["clip"]: r["fps"] for r in read(ARCHIVE / "runs.csv")}
    originals = group(read(ARCHIVE / "control.csv"), "clip")
    prefixes = []
    failure_hash = None
    for label, arm in (("control", "C"), ("path", "path"), ("retry", "retry")):
        tables = [trace_rows(folder, label, kind, write) for kind in ("gates", "attempts", "packets")]
        remaining = {("exvs", live.GRID[0])} if arm == "retry" else grid.copy()
        for run in read(folder / f"{label}_runs.csv"):
            name, point = run["clip"], int(run["point"])
            remaining.remove((name, point))
            data = [table.pop((name, str(point))) for table in tables]
            check(run["fps"] == cadences[name] and int(run["frames"]) == len(originals[name,]), name)
            if (name, point) == ("exvs", live.GRID[0]):
                # One extra attempt at the same credit follows the identical failing prefix.
                if arm == "C":
                    failure_hash = run["sha256"]
                    prefixes = data
                else:
                    check(run.get("prefix_sha256", run["sha256"]) == failure_hash, "prefix hash")
                    for part, prefix in zip(data, prefixes, strict=True):
                        check(part[:len(prefix)] == prefix, (arm, "failure prefix"))
            totals.append(audit_run(label, run, *data, index[name, arm, point]))
        check(not remaining and not any(tables), label)
    verify_table(folder / "gates.csv", totals, write)
    times = group(read(folder / "speed.csv"), "clip", "policy")
    curves = []
    for name in CLIPS:
        base, path = (times.pop((name, p)) for p in ("control", "path"))
        for rows, arm in ((base, "C"), (path, "path")):
            check([r["pair"] for r in rows] == ["0", "1"], name)
            check(all(r["sha256"] == index[name, arm, 8_000_000]["sha256"] and
                      int(r["point"]) == 8_000_000 and float(r["filler_kbps"]) == 0 for r in rows), name)
        ratios = {k+"_ratio": median(float(t[k])/float(c[k]) for c, t in zip(base, path, strict=True))
                  for k in live.TIMING}
        curves.append(dict(clip=name, **live.bd_rates(index, name, "path", live.GRID), **ratios))
    check(not times, "extra timing")
    verify_table(folder / "curves.csv", curves, write)
    valid = [r for r in curves if all(r[m] is not None for m in live.METRICS)]
    wins = sum(r["ssim"] < 0 and r["vmaf"] < 0 for r in valid)
    speed_ratio = fmean(r["wall_fps_ratio"] for r in curves)
    psnr = fmean(r["psnr"] for r in valid) if valid else None
    failures = sum(bool(index[n, "path", p]["error"]) for n, p in grid)
    new = sum(1 for n, p in grid if index[n, "path", p]["error"] and not index[n, "C", p]["error"])
    follow = wins >= 3 and psnr <= 1 and not new and speed_ratio >= .95
    verify_table(folder / "decision.csv", [dict(valid=len(valid), wins=wins, mean_psnr=psnr,
                 wall_ratio=speed_ratio, failures=failures, new_failures=new, follow=follow)], write)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--collect", type=Path, help="new output directory for a patched replay")
    mode.add_argument("--audit", nargs="?", const=RESULTS, type=Path, help="check an archive without media")
    args = parser.parse_args()
    if args.audit:
        audit(args.audit)
        return
    check(not any(k.startswith("WMEDIA_BENCH_") for k in os.environ), "unexpected tuning")
    folder = args.collect
    folder.mkdir(parents=True)
    trace(folder, WORK / "trace", "control")
    trace(folder, WORK / "pathtrace", "path")
    with patch.dict(os.environ, WMEDIA_BENCH_VBV_SKIP="25,46,96,retry"):
        trace(folder, WORK / "trace", "retry")
    replay(folder)
    curves(folder, WORK / "path")
    speed(folder)
    recovery(folder)
    audit(folder, write=True)


if __name__ == "__main__":
    main()
