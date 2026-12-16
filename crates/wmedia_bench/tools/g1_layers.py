"""G1.1b mixture recovery and held-out error. No encoder or downloads."""
import argparse
import csv
import hashlib
import math
import subprocess
import sys
import time
from collections import defaultdict
from pathlib import Path
from statistics import mean

from corpus import cache_root
from g1 import ADDITIONAL, ORIGINAL, ROOT, crop
from tracks import locked_inputs


def gain(reference, candidate):
    if reference == candidate == 0:
        return ""
    if min(reference, candidate) == 0:
        return "-inf" if not reference else "inf"
    return f"{10 * math.log10(reference / candidate):.6f}"


def pool(rows):
    def total(key):
        return sum(float(r[key]) for r in rows)

    def average(key):
        return mean(float(r[key]) for r in rows)

    case = rows[0]["case"]
    splits = sum(int(r["split"]) for r in rows)
    db = gain(total("single"), total("selected"))
    vs_cancel = gain(total("cancel"), total("selected"))
    if case in ("Noise", "Single", "Same"):
        return splits, "", "", "", db, vs_cancel, "fail" if splits else "pass"
    twice = 2 * total("tp")
    f1 = twice / (twice + total("fp") + total("fn"))
    corr, error = average("min_corr"), average("weight_error")
    decision = ""
    if case == "Main":
        passed = (f1 >= .90 and corr >= .90 and error <= .05 and total("single") > 0
                  and total("single") >= 10**.3 * total("selected"))
        decision = "pass" if passed else "fail"
    return splits, f"{f1:.6f}", f"{corr:.6f}", f"{error:.6f}", db, vs_cancel, decision


def summary(raw, start):
    expected = {("Main", str(p), w) for p in range(3) for w in ("0.25", "0.5", "0.75")}
    expected.update((name, "0", weight) for name, weight in
                    [("Weak", "0.125"), ("Contrast", "0.5"), ("Single", "1"),
                     ("Same", "0.5"), ("Noise", "0.5")])
    groups = defaultdict(list)
    for row in csv.DictReader(raw.decode("ascii").splitlines()):
        if row["selected"] != row["joint" if int(row["split"]) else "single"]:
            raise ValueError("inconsistent selection")
        groups[row["case"], row["pair"], row["weight"]].append(row)
    if groups.keys() != expected:
        raise ValueError("unexpected mixture groups")
    yield ("case", "pair", "weight", "splits", "f1", "min_corr", "weight_mae", "gain_db", "vs_cancel_db", "gate")
    for key, rows in groups.items():
        if sorted((int(r["frames"]), int(r["seed"])) for r in rows) != [
                (n, s) for n in (8, 16) for s in range(start, start+3)]:
            raise ValueError("missing or duplicate samples")
        yield (*key, *pool(rows))


def development(binary, root):
    clips = set(ORIGINAL + ADDITIONAL)
    pending = clips.copy()
    elapsed = 0.
    for path, w, h, _, n in locked_inputs("dev", root, clips):
        with path.open("rb") as source:
            data = crop(source, w, h, n)
        start = time.perf_counter()
        raw = subprocess.check_output([binary, "separate"], input=data)
        elapsed += time.perf_counter() - start
        row, = csv.DictReader(raw.decode("ascii").splitlines())
        if pending == clips:
            yield ("clip", "crop_sha256", *row, "vs_single_db", "vs_previous_db")
        pending.remove(path.stem)
        selected = float(row["selected"])
        yield (path.stem, hashlib.sha256(data).hexdigest(), *row.values(),
               gain(float(row["single"]), selected), gain(float(row["previous"]), selected))
    if pending:
        raise ValueError(f"missing inputs {pending}")
    print(f"Dev processes including startup and pipes took {elapsed:.3f} s", file=sys.stderr)


def save(path, rows):
    rows = list(rows)
    with path.open("w", newline="") as stream:
        csv.writer(stream, lineterminator="\n").writerows(rows)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/examples/g1")
    parser.add_argument("--out", type=Path, default=ROOT / "target/g11b/report")
    parser.add_argument("--root", type=Path, default=cache_root())
    parser.add_argument("--dev", action="store_true")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    for cmd, start in [("mixtures", 1), ("replicate", 4)]:
        raw = subprocess.check_output([args.binary, cmd])
        save(args.out / f"{cmd}_summary.csv", summary(raw, start))
        (args.out / f"{cmd}.csv").write_bytes(raw)
    if args.dev:
        save(args.out / "development.csv", development(args.binary, args.root))


if __name__ == "__main__":
    main()
