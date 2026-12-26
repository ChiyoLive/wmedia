"""Guard paired mac-v1 vs omission runs. Read no media with --audit."""
import argparse
from collections import defaultdict
from contextlib import redirect_stdout
import csv
import json
from math import isfinite
from pathlib import Path
from statistics import median
import sys

import _common  # noqa: F401
import ablate
from scorecard import REPEAT_ALL
import confirm
import cpu_load
import report
import scorecard
import tracks


SAMPLES = REPEAT_ALL | {"cdef-dance", "circus-720", "shaka-apex", "zero-ad"}
TOP = REPEAT_ALL | {"cdef-dance"}
HEADER = ("mode,variant,clip,point,base_fps,omit_fps,fps_change_percent,"
          "base_cpu_s_per_s,omit_cpu_s_per_s,cpu_change_percent,"
          "base_p99_ms,omit_p99_ms,p99_change_percent,"
          "min_pair_change_percent,max_pair_change_percent").split(",")


def design(quality, screens, supplement=False):
    meta = scorecard.inputs(("regression", "dev"))
    base = {(r["mode"], r["clip"], int(r["point"])): r["sha256"]
            for r in quality if r["side"] == "wmedia"}
    probes = report.unique(screens, ["mode", "variant", "clip", "point"])
    for mode in ablate.JOINT:
        for variant, omit in ablate.variants(mode).items():
            hashes = {}
            for clip in sorted(SAMPLES):
                grid = tracks.ladder(mode, int(meta[clip]["height"]))
                for p in (grid[2:] if clip in TOP else grid[2:3]):
                    key = mode, clip, p
                    row = probes[mode, variant, clip, str(p)]
                    if row["sha256"] and key in base:
                        hashes[key] = {"reference": base[key], "wmedia": row["sha256"]}
            if supplement:
                # This diagnostic covers infrequent changes missed by the
                # common third and highest rates. Keep its results separate.
                changed = {}
                for key, original in base.items():
                    m, c, p = key
                    if m == mode:
                        new = probes[m, variant, c, str(p)]["sha256"]
                        if new and new != original:
                            changed[key] = {"reference": original, "wmedia": new}
                if len(changed) > 12:
                    continue
                hashes = {k: v for k, v in changed.items() if k not in hashes}
                if not hashes:
                    continue
            yield (mode, variant), omit, hashes


def measurements(key, configs, sources, hashes):
    mode, clip, p = key
    src, w, h, fps, frames = sources[clip]
    for i, side in enumerate(("reference", "wmedia", "wmedia", "reference", "reference", "wmedia")):
        row = tracks.measure(configs[side], src.resolve(), h, p, True, i // 2,
                             width=w, fps=fps, frames=frames)
        row[3] = side
        if row[-1] != hashes[key][side]:
            raise ValueError(f"changed stream {key} {side}")
        yield row


def summarize(variant, hashes, rows, logs):
    report.check_load(rows, logs)
    groups = defaultdict(lambda: defaultdict(list))
    for r in rows:
        key = r["mode"], r["clip"], int(r["point"])
        side = r["side"]
        if hashes[key][side] != r["sha256"]:
            raise ValueError(f"changed {key} {side}")
        groups[key][side].append(r)
    if groups.keys() != hashes.keys():
        raise ValueError("wrong paired comparison coverage")

    def change(a, b):
        if not (isfinite(a) and isfinite(b) and a > 0 and b > 0):
            raise ValueError("invalid timing")
        return 100 * (b / a - 1)

    for (mode, clip, rate), sides in groups.items():
        values = [mode, variant, clip, rate]
        for name in ("wall_fps", "cpu_s_per_s", "p99_ms"):
            a, b = (median(float(r[name]) for r in sides[s]) for s in ("reference", "wmedia"))
            values.extend([a, b, change(a, b)])
        pairs = [change(float(a["wall_fps"]), float(b["wall_fps"]))
                 for a, b in zip(sides["reference"], sides["wmedia"], strict=True)]
        yield [*values, min(pairs), max(pairs)]


def audit(folder, plan):
    def by_variant(path):
        data = defaultdict(list)
        for r in report.rows(folder / path):
            data[r["mode"], r["variant"]].append(r)
        return data

    rows, logs = by_variant("pairs.csv"), by_variant("pairs-load.csv")
    for name, _, hashes in plan:
        yield from summarize(name[1], hashes, rows.pop(name), logs.pop(name))
    if rows or logs:
        raise ValueError("unexpected timing rows")


def run(args, plan):
    folder = args.directory
    work = folder / ".runs"
    work.mkdir(parents=True, exist_ok=True)
    files = (args.quality, args.screens, args.encoder, tracks.PRESETS["mac-v1"],
             tracks.DEFAULT.with_suffix(".lock.csv"), Path(__file__),
             *(Path(m.__file__) for m in (ablate, confirm, tracks, cpu_load, report)))
    digest = [args.supplement, *[tracks.corpus.digest(p) for p in files]]
    stamp = work / "inputs.json"
    if stamp.exists() and json.loads(stamp.read_text()) != digest:
        raise ValueError("different sweep inputs")
    stamp.write_text(json.dumps(digest))
    selected = {clip for _, _, hashes in plan for _, clip, _ in hashes}
    meta = scorecard.inputs(("regression", "dev"))
    splits = sorted({meta[c]["split"] for c in selected})
    sources = {s[0].stem: s for split in splits
               for s in tracks.locked_inputs(split, tracks.corpus.cache_root(), selected)}
    timed, attempts = [], []
    for (mode, variant), omit, hashes in plan:
        cfg = {s: ablate.config(mode, args.encoder, keys)
               for s, keys in (("reference", []), ("wmedia", omit))}
        label = f"{mode}-{variant}"
        rows, logs = confirm.checkpoints(work / label, sorted(hashes),
                                         lambda k: measurements(k, cfg, sources, hashes),
                                         args.busy_retries, folder / "pairs-busy.log", label)
        list(summarize(variant, hashes, rows, logs))
        timed.extend({"variant": variant, **r} for r in rows)
        attempts.extend({"variant": variant, **r} for r in logs)
    for name, group in (("pairs", timed), ("pairs-load", attempts)):
        confirm.write(folder / f"{name}.csv", group[0], (r.values() for r in group))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("screens", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    parser.add_argument("--busy-retries", type=int, default=0)
    parser.add_argument("--audit", action="store_true", help="recompute archived summary only")
    parser.add_argument("--supplement", action="store_true",
                        help="separate off-grid timing for removals affecting 1-12 comparable streams")
    args = parser.parse_args()
    if args.busy_retries < 0:
        parser.error("expected a nonnegative busy retry count")
    plan = list(design(report.rows(args.quality), report.rows(args.screens), args.supplement))
    if not plan:
        parser.error("no eligible points")
    if not args.audit:
        with redirect_stdout(sys.stderr):
            run(args, plan)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(HEADER)
    for row in audit(args.directory, plan):
        writer.writerow(round(x, 4) if isinstance(x, float) else x for x in row)


if __name__ == "__main__":
    main()
