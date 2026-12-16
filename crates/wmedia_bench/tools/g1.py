"""Reproduce G1 source recovery and coverage. Reads only locked dev crops."""
import argparse
import csv
import hashlib
import subprocess
import sys
import time
from collections import Counter, defaultdict
from pathlib import Path

from corpus import cache_root, check_pair, clip_path, pixels
from corpus_manifest import DEFAULT, load

ROOT = Path(__file__).resolve().parents[3]
ORIGINAL = ("ohka-art", "shaka-driving", "exvs", "ananta")
ADDITIONAL = ("ileheart-milk-crown", "ikiru", "shaka-apex", "mini-metro")
PRIMARY = ("Static", "Pan", "Hud", "Reveal", "Ramp")
SCENES = PRIMARY + ("ZoomTurn", "Repeat", "Noise", "Blend")
METHODS = ("sad", "rank1", "chain", "visible", "aligned", "bridge")
SIDE = 96
LENGTH = 16
ANCHORS = {y * SIDE + x for y in range(2, SIDE, 4) for x in range(2, SIDE, 4)}


def ratio(n, d):
    return f"{n/d:.6f}" if d else ""


def summarize(rows):
    counts = defaultdict(Counter)
    expected = {(s, n, seed, m) for s in SCENES for n in (8, 16)
                for seed in range(1, 4) for m in METHODS}
    for row in rows:
        scene, method = row["scene"], row["method"]
        expected.remove((scene, int(row["frames"]), int(row["seed"]), method))
        counts[scene, method].update({key: int(row[key]) for key in
                                     ("tp", "fp", "fn", "returns", "recovered", "eligible", "exact")})
    if expected:
        raise ValueError("incomplete synthetic results")
    yield ("scene", "method", "tp", "fp", "fn", "f1", "return_recall", "whole_track", "primary_gate")
    for (scene, method), c in counts.items():
        twice = 2*c["tp"]
        total = twice + c["fp"] + c["fn"]
        gate = ""
        if method == "visible" and scene in PRIMARY:
            gate = "pass" if total and 10*twice >= 9*total else "fail"
        yield (scene, method, c["tp"], c["fp"], c["fn"], ratio(twice, total),
               ratio(c["recovered"], c["returns"]), ratio(c["exact"], c["eligible"]), gate)


def crop(stream, w, h, frames):
    if min(w, h) < SIDE or frames < LENGTH:
        raise ValueError("short input")
    start = (frames - LENGTH)//2
    data = bytearray()
    for t in range(start, start + LENGTH):
        stream.seek(t * (w*h*3//2) + (h-SIDE)//2*w)
        for _ in range(SIDE):
            x = (w-SIDE)//2
            data.extend(stream.read(w)[x:x+SIDE])
    if len(data) != LENGTH * SIDE**2:
        raise ValueError("short crop")
    return data


def coverage(raw):
    anchors = defaultdict(set)
    sites = Counter()
    multi = Counter()
    for method, *track in csv.reader(raw.decode("ascii").splitlines()):
        if method not in METHODS or len(track) != LENGTH or not track[0]:
            raise ValueError("invalid track")
        first = int(track[0])
        if first in anchors[method] or any(not 0 <= int(v) < SIDE**2 for v in track if v):
            raise ValueError("invalid observation")
        anchors[method].add(first)
        count = sum(bool(v) for v in track[1:])
        sites[method] += count
        multi[method] += count >= 2
    for method in METHODS:
        if anchors[method] != ANCHORS:
            raise ValueError("missing anchors")
        yield method, ratio(sites[method], len(ANCHORS)*(LENGTH-1)), ratio(multi[method], len(ANCHORS))


def development(binary, root):
    locked = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    check_pair(load(DEFAULT), locked)
    names = ORIGINAL + ADDITIONAL
    if len({locked[n]["content_id"] for n in names}) != len(names):
        raise ValueError("duplicate content")
    yield ("clip", "set", "crop_sha256", "tracks_sha256", "method", "coverage", "three_or_more")
    seconds = 0.0
    for name in names:
        row = locked[name]
        if row["split"] != "dev" or row["pixel_format"] != "yuv420p":
            raise ValueError("expected locked dev I420")
        path = clip_path(row, root)
        pixels(row, path)
        with path.open("rb") as source:
            data = crop(source, int(row["width"]), int(row["height"]), int(row["frame_count"]))
        start = time.perf_counter()
        raw = subprocess.check_output([binary, "tracks"], input=data)
        seconds += time.perf_counter() - start
        for stats in coverage(raw):
            yield (name, "original" if name in ORIGINAL else "additional",
                   hashlib.sha256(data).hexdigest(), hashlib.sha256(raw).hexdigest(), *stats)

    print(f"dev tracks only, including process startup and pipes: {seconds:.3f} s", file=sys.stderr)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", type=Path, default=ROOT / "target/release/examples/g1")
    parser.add_argument("--out", type=Path, default=ROOT / "target/g1")
    parser.add_argument("--root", type=Path, default=cache_root())
    parser.add_argument("--dev", action="store_true", help="also read the eight locked development clips")
    args = parser.parse_args()
    args.out.mkdir(parents=True, exist_ok=True)
    (args.out / "bits.csv").write_bytes(subprocess.check_output([args.binary, "bits"]))
    raw = subprocess.check_output([args.binary, "synthetic"])
    summary = list(summarize(csv.DictReader(raw.decode("ascii").splitlines())))
    (args.out / "synthetic.csv").write_bytes(raw)
    with (args.out / "summary.csv").open("w", newline="") as stream:
        csv.writer(stream, lineterminator="\n").writerows(summary)
    if args.dev:
        rows = list(development(args.binary, args.root))
        with (args.out / "development.csv").open("w", newline="") as stream:
            csv.writer(stream, lineterminator="\n").writerows(rows)


if __name__ == "__main__":
    main()
