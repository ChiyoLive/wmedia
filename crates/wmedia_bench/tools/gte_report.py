"""Audit paired observations and rank blocks on each excluded development work."""
import argparse
from collections import defaultdict
import csv
from math import isfinite
from pathlib import Path
from statistics import correlation, fmean, pstdev

from corpus import digest
from corpus_manifest import DEFAULT, load
from gte import CLIPS, WORK

ARCHIVE = Path(__file__).resolve().parents[1] / "results/gte/live"
DETAIL = ("anchor block decode pts kind past future initial qp price_q8 actual "
          "base_bits trial_bits base_sse trial_sse changed").split()
B = ("mbtree", "refs", "duration", "max_distance")
C = (*B, "hull")
CONTROLS = ("A", "count", "B")


def read(path):
    with path.open(newline="") as f:
        return list(csv.DictReader(f))


def save(path, rows):
    with path.open("w", newline="") as f:
        writer = csv.DictWriter(f, fieldnames=rows[0], lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows)


def check(ok, detail):
    if not ok:
        raise ValueError(f"GTE audit failed: {detail}")


def group(rows, *fields):
    groups = defaultdict(list)
    for r in rows:
        groups[tuple(r[k] for k in fields)].append(r)
    return groups


def gather(folder):
    """Keep only numerical observations and receipts. No paths or media."""
    lock = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    results = defaultdict(list)
    for name in CLIPS:
        src = WORK / name
        receipt = (src / "plan.sha256").read_text().splitlines()
        for file, sha in zip(("manifest.csv", "control.csv", "control.264", "control.yuv"),
                             receipt, strict=True):
            digest(src / file, sha)
        for file in ("manifest.csv", "control.csv", "features.csv"):
            results[file].extend(dict(clip=name, **r) for r in read(src / file))
        log = (src / "collect.log").read_text()
        check("test result: ok. 1 passed" in log, name)
        windows = group(read(src / "manifest.csv"), "pts")
        pictures = 0
        for (pts,), probes in windows.items():
            r = probes[0]
            line = (f"verified anchor {pts}, decode {r['decode']} in "
                    f"{r['idr']}..{r['stop_decode']}, collect=true")
            check(log.splitlines().count(line) == 1, line)
            pictures += (int(r["stop_decode"]) - int(r["idr"])) * (1 + len(probes))
            with (src / f"pairs-{pts}.csv").open() as f:
                for fields in csv.reader(f):
                    results["pictures.csv"].append(dict(clip=name, **dict(zip(DETAIL, fields, strict=True))))
        usage, = read(src / "usage.csv")
        results["runs.csv"].append(dict(clip=name, fps=lock[name]["fps"],
                                        input_sha256=lock[name]["pixel_sha256"],
                                        stream_sha256=receipt[2], recon_sha256=receipt[3],
                                        verified_pictures=pictures, **usage))
    for name, rows in results.items():
        save(folder / name, rows)


def budget(control, fps):
    """Available bits just before each AU, with exact fractional refills."""
    credit = capacity = 8_000_000
    remainder = 0
    result = []
    for i, r in enumerate(control):
        check(int(r["decode"]) == i, (r["clip"], i))
        result.append(credit)
        credit -= int(r["bits"])
        check(credit >= 0, ("control VBV", r))
        refill, remainder = divmod(capacity + remainder, fps)
        credit = min(capacity, credit + refill)
    return result


def label(sample, rows, control, credits, fps):
    """Report trial minus control for bits and SSE. Savings have the opposite sign."""
    start = int(sample["decode"])
    stop = int(sample["stop_decode"])
    check([int(r["decode"]) for r in rows] == list(range(start, stop)) and stop > start + 1,
          ("coverage", sample))
    check(rows[0]["kind"] == "P" and rows[0]["pts"] == sample["pts"], sample)
    credit = credits[start]
    minimum = credit
    delta = []
    for i, r in enumerate(rows, start):
        c = control[i]
        qp = int(r["qp"])
        check((r["pts"], r["qp"], r["initial"], r["base_bits"]) ==
              (c["pts"], c["qp"], c["initial"], c["bits"]), ("control", r))
        check(r["kind"] in ("P", "B", "D") and int(r["past"]) < int(r["pts"]), r)
        check((r["kind"] == "B") == bool(r["future"]), r)
        if r["future"]:
            check(int(r["future"]) > int(r["pts"]), r)
        check((i == start) == bool(r["actual"]), r)
        price = int(r["price_q8"])
        check(price == [14, 17, 22][qp % 3] << (qp // 3), ("price", r))
        trial = int(r["trial_bits"])
        check(trial > 0 and trial % 8 == 0 and r["changed"] in ("0", "1"), r)
        credit -= trial
        minimum = min(minimum, credit)
        credit = min(8_000_000, credit + (8_000_000 * (i + 1)) // fps - (8_000_000 * i) // fps)
        bits = trial - int(r["base_bits"])
        sse = int(r["trial_sse"]) - int(r["base_sse"])
        check(r["changed"] == "1" or sse == 0, r)
        delta.append((bits, sse, -256 * sse - price * bits))
    bits, err, current = delta[0]
    later_bits, later_err, later = map(sum, zip(*delta[1:]))
    return dict(sample, actual=rows[0]["actual"], changed=sum(int(r["changed"]) for r in rows),
                min_credit=minimum, bits=bits, sse=err, dependent_bits=later_bits,
                dependent_sse=later_err, current=current/256, dependent=later/256,
                net=(current+later)/256)


def audit(folder):
    lock = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    manifest = read(folder / "manifest.csv")
    schedules = group(read(folder / "control.csv"), "clip")
    pairs = group(read(folder / "pictures.csv"), "clip", "anchor", "block")
    resources = group(read(folder / "runs.csv"), "clip")
    features = group(read(folder / "features.csv"), "clip", "pts")
    check(len(manifest) == len(pairs) == 512, "pair count")
    planned = group(manifest, "clip")
    check(set(planned) == set(schedules) == {(name,) for name in CLIPS}, "clips")
    labels = []
    for name in CLIPS:
        control = schedules[name,]
        fps = int(lock[name]["fps"])
        check(len(control) == int(lock[name]["frame_count"]), name)
        check(sorted(int(r["pts"]) for r in control) == list(range(len(control))), name)
        credits = budget(control, fps)
        anchors = group(planned[name,], "pts")
        check(len(anchors) == 8, name)
        run, = resources.pop((name,))
        check(run["fps"] == str(fps) and run["input_sha256"] == lock[name]["pixel_sha256"],
              ("source", name))
        verified = 0
        for (pts,), samples in anchors.items():
            check(len(samples) == 16, (name, pts))
            first = samples[0]
            timing, = features.pop((name, pts))
            check(all(int(timing[k]) >= 0 for k in
                      ("trace_ns", "hull_ns", "point_bytes", "scratch_bytes")), timing)
            start, anchor, stop = (int(first[k]) for k in ("idr", "decode", "stop_decode"))
            check(0 <= start < anchor < stop <= len(control) and
                  stop <= anchor + 11 and stop <= start + 60, first)
            check(sorted(int(c["pts"]) for c in control[start:stop]) == list(range(start, stop)),
                  ("display order", name, pts))
            verified += (stop-start) * (1 + len(samples))
            baseline = None
            for r in samples:
                key = name, pts, r["block"]
                check(all(r[k] == first[k] for k in ("decode", "idr", "stop_decode", "preview")), key)
                check(0 < int(r["target"]) <= 51 and 0 <= int(r["block"]) < 120*67, key)
                check(0 <= int(r["duration"]) <= int(r["preview"]) <= 10, key)
                check(0 <= float(r["max_distance"]) <= float(r["hull"]) and
                      all(isfinite(float(r[k])) for k in C), key)
                rows = pairs.pop(key)
                signature = [(x["decode"], x["kind"], x["past"], x["future"], x["base_sse"]) for x in rows]
                check(baseline is None or baseline == signature, ("inconsistent window", key))
                baseline = signature
                labels.append(label(r, rows, control, credits, fps))
        check(verified == int(run["verified_pictures"]), ("decoder coverage", name))
    check(not pairs and not resources and not features, "unexpected probes")
    return labels


def ridge(train, fields):
    """Solve (X'X/n + .01 I) b = X'y/n on standardized training data."""
    n = len(train)
    columns = [[float(r[k]) for r in train] for k in fields]
    means = list(map(fmean, columns))
    scales = [pstdev(col) or 1 for col in columns]
    x = [[(v-m)/s for v in col] for col, m, s in zip(columns, means, scales)]
    intercept = fmean(r["net"] for r in train)
    y = [r["net"] - intercept for r in train]

    def dot(a, b):
        return sum(l*r for l, r in zip(a, b)) / n

    # Positive ridge makes the normal matrix positive definite, including
    # constant columns and pairs of perfectly collinear motion features.
    matrix = [[dot(a, b) + (0.01 if i == j else 0) for j, b in enumerate(x)] + [dot(a, y)]
              for i, a in enumerate(x)]
    for i, row in enumerate(matrix):
        pivot = row[i]
        check(pivot > 0, "ridge pivot")
        row[:] = [v / pivot for v in row]
        for j, other in enumerate(matrix):
            if j != i:
                other[:] = [v - other[i]*b for v, b in zip(other, row)]
    weights = [row[-1] for row in matrix]

    def predict(row):
        return intercept + sum(w*(float(row[k])-m)/s
                               for w, k, m, s in zip(weights, fields, means, scales))
    return predict, [(k, m, s, w) for k, m, s, w in zip(fields, means, scales, weights)]


def predict(labels, models_to_fit=(("B", B), ("C", C))):
    models = []
    for name in CLIPS:
        train = [r for r in labels if r["clip"] != name]
        test = [r for r in labels if r["clip"] == name]
        check(len(train) == 384 and len(test) == 128, name)
        for r in test:
            r.update(A=int(r["mbtree"]), count=int(r["refs"]), oracle=r["net"])
        for policy, fields in models_to_fit:
            model, terms = ridge(train, fields)
            for k, mean, scale, weight in terms:
                models.append(dict(excluded=name, policy=policy, feature=k, mean=mean,
                                   scale=scale, weight=weight, intercept=fmean(r["net"] for r in train)))
            for r in test:
                r[policy] = model(r)
    return models


def top(samples, policy):
    return sorted(samples, key=lambda r: (-r[policy], int(r["block"])))[:4]


def spearman(samples, policy):
    x = [r[policy] for r in samples]
    y = [r["net"] for r in samples]
    if len(set(x)) < 2 or len(set(y)) < 2:
        return None
    return correlation(x, y, method="ranked")


def scores(labels, candidate="C", controls=CONTROLS):
    policies = (*controls, candidate, "oracle")
    windows, summary = [], []
    for (name, pts), samples in group(labels, "clip", "pts").items():
        winners = {p: top(samples, p) for p in policies}
        result = dict(clip=name, pts=pts)
        for p, selected in winners.items():
            result[p] = fmean(r["net"] for r in selected)
            result[f"{p}_blocks"] = " ".join(r["block"] for r in selected)
        result[f"{candidate}_minus_{controls[-1]}"] = result[candidate] - result[controls[-1]]
        result[f"{candidate}_regret"] = result["oracle"] - result[candidate]
        windows.append(result)
    for name in CLIPS:
        rows = [r for r in windows if r["clip"] == name]
        probes = [r for r in labels if r["clip"] == name]
        row = dict(clip=name, changed=sum(r["changed"] > 0 for r in probes),
                   effective_changed=sum(int(r["actual"]) != int(r["effective"]) for r in probes),
                   positive=sum(r["net"] > 0 for r in probes),
                   zero=sum(r["net"] == 0 for r in probes),
                   negative=sum(r["net"] < 0 for r in probes))
        for p in policies:
            row[p] = fmean(r[p] for r in rows)
            if p != "oracle":
                row[f"{p}_rho"] = spearman(probes, p)
        for p in controls:
            row[f"{candidate}_minus_{p}"] = row[candidate] - row[p]
        row[f"{candidate}_regret"] = row["oracle"] - row[candidate]
        row["win"] = clears(row, candidate, controls)
        summary.append(row)
    return windows, summary


def clears(row, candidate, controls):
    return row[candidate] > max(0, *(row[k] for k in controls))


def decision(summary, candidate="C", controls=CONTROLS):
    check(len(summary) == 4 and {r["clip"] for r in summary} == set(CLIPS), "four clips")
    means = {k: fmean(r[k] for r in summary) for k in (*controls, candidate, "oracle")}
    wins = sum(clears(r, candidate, controls) for r in summary)
    return dict(**means, wins=wins, advance=wins >= 3 and clears(means, candidate, controls))


def verify_table(path, rows, write):
    if write:
        save(path, rows)
    else:
        saved = read(path)
        check(len(saved) == len(rows), path)
        for old, new in zip(saved, rows):
            check(old.keys() == new.keys(), path)
            for k, v in new.items():
                if isinstance(v, float):
                    check(abs(float(old[k]) - v) <= 1e-8, (path, k, v, old[k]))
                else:
                    check(old[k] == ("" if v is None else str(v)), (path, k, v, old[k]))


def report(folder, *, write=False):
    labels = audit(folder)
    check(all(r["min_credit"] >= 0 for r in labels), "trial exceeded VBV credit")
    models = predict(labels)
    windows, summary = scores(labels)
    for filename, rows in [("models", models), ("probes", labels), ("windows", windows),
                           ("scores", summary), ("decision", [decision(summary)])]:
        path = folder / f"{filename}.csv"
        verify_table(path, rows, write)
    print(decision(summary))


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--gather", action="store_true", help="import completed replay logs into a fresh folder")
    p.add_argument("directory", type=Path, nargs="?", default=ARCHIVE)
    args = p.parse_args()
    if args.gather:
        args.directory.mkdir(parents=True, exist_ok=False)
        gather(args.directory)
    report(args.directory, write=args.gather)
