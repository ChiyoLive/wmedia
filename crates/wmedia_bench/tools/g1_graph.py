"""G1.2a source recovery and nested predictor comparison on locked inputs."""
import argparse
import csv
import hashlib
import math
import subprocess
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

from corpus import cache_root
from g1 import ADDITIONAL, ANCHORS, ORIGINAL, ROOT, SCENES, crop, ratio
from g1_layers import save
from tracks import locked_inputs

PIXELS = 88**2
TILES = 12**2
PREDICTORS = ("copy", "pair", "short", "aligned", "cancel", "global", "graph")


def check_prediction(row):
    """Nested candidates cannot raise the hindsight minimum."""
    low, high = float(row["base_best"]), float(row["best"])
    base, extended = float(row["base"]), float(row["extended"])
    if not (0 <= high <= low <= base and high <= extended):
        raise ValueError("inconsistent hindsight bound")
    if not 0 <= int(row["worse"]) <= int(row["chosen"]) <= TILES:
        raise ValueError("invalid tile counts")
    if any(not math.isfinite(float(row[k])) or float(row[k]) < high for k in PREDICTORS):
        raise ValueError("invalid predictor SSE")


def score(name, rows):
    c = Counter()
    for row in rows:
        check_prediction(row)
        c.update({k: int(row[k]) for k in ("tp", "fp", "fn", "single_tp", "single_fp", "single_fn",
                                          "returns", "recovered", "eligible", "substitutes")})

    def f1(prefix):
        twice = 2*c[prefix+"tp"]
        return twice, twice+c[prefix+"fp"]+c[prefix+"fn"]

    trials = len(ANCHORS)*sum(int(row["frames"])-2 for row in rows)
    num, den = f1("")
    gate = ""
    if name == "Noise":
        gate = "pass" if 100*c["fp"] <= trials else "fail"
    elif name != "ZoomTurn":
        passed = den > 0 and num*10 >= (8 if name == "Panels" else 9)*den
        if name == "Reveal":
            passed &= c["returns"] > 0 and c["recovered"]*10 >= 8*c["returns"]
        if name == "Repeat":
            passed &= c["eligible"] > 0 and c["substitutes"]*10 >= 9*c["eligible"]
        gate = "pass" if passed else "fail"
    return (name, ratio(num, den), ratio(*f1("single_")), ratio(c["recovered"], c["returns"]),
            ratio(c["substitutes"], c["eligible"]), ratio(c["fp"], trials), gate)


def summarize(raw, start):
    groups = defaultdict(list)
    for row in csv.DictReader(raw.decode("ascii").splitlines()):
        groups[row["scene"]].append(row)
    expected = {"Panels", "Offset"} if start == 7 else {*SCENES, "Panels"}
    if set(groups) != expected:
        raise ValueError("unexpected or missing scene")
    yield ("scene", "f1", "single_f1", "return_recall", "substitute_recall", "fp_per_probe", "gate")
    for name, rows in groups.items():
        if sorted((int(r["frames"]), int(r["seed"])) for r in rows) != [
                (n, s) for n in (8, 16) for s in range(start, start+3)]:
            raise ValueError("missing or duplicate windows")
        result = score(name, rows)
        yield (*result[:-1], "") if start == 7 else result


def development(binary, root, dump):
    pending = set(ORIGINAL + ADDITIONAL)
    elapsed = 0.
    for path, w, h, _, n in locked_inputs("dev", root, pending.copy()):
        pending.remove(path.stem)
        with path.open("rb") as source:
            data = crop(source, w, h, n)
        start = time.perf_counter()
        raw = subprocess.check_output([binary, "graph-crop"], input=data)
        elapsed += time.perf_counter()-start
        row, = csv.DictReader(raw.decode("ascii").splitlines())
        check_prediction(row)
        if dump:
            dump.mkdir(parents=True, exist_ok=True)
            with (dump / (path.stem + ".csv")).open("wb") as output:
                subprocess.run([binary, "graph-dump"], input=data, stdout=output, check=True)
        yield dict(clip=path.stem, crop_sha256=hashlib.sha256(data).hexdigest(), **row)
    if pending:
        raise ValueError(f"missing inputs {pending}")
    print(f"Dev tracking including pipes and startup took {elapsed:.3f} s", file=sys.stderr)


def decision(rows):
    if len(rows) != 8 or {r["clip"] for r in rows} != set(ORIGINAL + ADDITIONAL):
        raise ValueError("expected eight distinct dev inputs")
    wins = sum(float(r["extended"]) < float(r["base"]) for r in rows)

    def mse(key):
        return sum(float(r[key]) for r in rows) / (len(rows)*PIXELS)

    keys = ("base", "extended", "base_best", "best")
    yield ("wins", *[k+"_mse" for k in keys], "gate")
    yield (wins, *(f"{mse(k):.8f}" for k in keys),
           "pass" if wins >= 5 and mse("extended") < mse("base") else "fail")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/examples/g1")
    parser.add_argument("--out", type=Path, default=ROOT / "target/g12a/report")
    parser.add_argument("--root", type=Path, default=cache_root())
    parser.add_argument("--dev", action="store_true")
    parser.add_argument("--dump", type=Path, help="optional local dev incidence directory")
    args = parser.parse_args()
    if args.dump and not args.dev:
        parser.error("--dump requires --dev")
    args.out.mkdir(parents=True, exist_ok=True)
    for cmd, start in [("graph", 1), ("graph-repeat", 4), ("graph-offset", 7)]:
        raw = subprocess.check_output([args.binary, cmd])
        save(args.out / f"{cmd}_summary.csv", summarize(raw, start))
        (args.out / f"{cmd}.csv").write_bytes(raw)
    if args.dev:
        rows = list(development(args.binary, args.root, args.dump))
        save(args.out / "decision.csv", decision(rows))
        save(args.out / "development.csv", [rows[0].keys(), *[row.values() for row in rows]])


if __name__ == "__main__":
    main()
