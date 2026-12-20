"""Replay frozen H.264 settings across two builds and require verified bitstreams."""
import argparse
import csv
import os
from pathlib import Path
import sys

import tracks
from cpu_load import LoadGuard
from tracks import ladder

RESULTS = Path(__file__).resolve().parents[1] / "results"
CLIPS = {f"{subject}{height}" for subject in ("camera", "game", "screen")
         for height in (720, 1080)}
QUALITY = {
    "zero": RESULTS / "motion/moving_skip.csv",
    "live": RESULTS / "buffered/live.csv",
    "recording": RESULTS / "buffered/recording.csv",
}


def settings(mode):
    """Match the measured ZeroLatency moving skip and fixed buffered sweeps."""
    if mode == "zero":
        return dict(CAVLC_I16="2", INTER_PRICES="12,8,19", ABR="43,60,6,60",
                    COARSE="24,6", SEARCH="4,16,24", P_VECTOR_RATE="10", QUIET="64",
                    PROJECTED="1", PARTITION_PROBE="16,6,2", MOVING_SKIP="80,6,145,64")
    common = dict(OVERLAP="1", TEMPORAL_SEED="1", B_PARTITION="8", B_PAN="6,24",
                  MOTION_FLOOR="0")
    if mode == "live":
        return dict(common, VBV_SKIP="25,46,96", SCROLL="256", INTRA_PROBE="12,250,6",
                    LIVE_STARTUP="12,16,200", REPEAT_FEEDBACK="6,6,60", LIVE_MOTION_RUN="1")
    return dict(common, DISPOSABLE_REPEAT="4,9")


def verified(mode, rows):
    hashes = {}
    for row in rows:
        if row["side"] != "wmedia":
            continue
        key = row["clip"], int(row["point"])
        if row["mode"] != mode or key in hashes or len(row["sha256"]) != 64:
            raise ValueError(f"invalid verified row for {mode} {key}")
        hashes[key] = row["sha256"]
    expected = {(clip, point) for clip in CLIPS
                for point in ladder(mode, 720 if clip.endswith("720") else 1080)}
    if hashes.keys() != expected:
        raise ValueError(f"unexpected {mode} quality coverage")
    return hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--root", type=Path, default=tracks.corpus.cache_root())
    parser.add_argument("--mode", choices=QUALITY, help="default is all three tracks")
    parser.add_argument("--all-points", action="store_true", help="time the full four-point ladder")
    parser.add_argument("--load-log", type=Path, help="check macOS background CPU and log attempts")
    args = parser.parse_args()
    if args.control.samefile(args.candidate):
        parser.error("provide two encoder builds")
    if any(key.startswith("WMEDIA_BENCH_") for key in os.environ):
        parser.error("unset WMEDIA_BENCH_* overrides before replaying fixed settings")
    sources = list(tracks.locked_inputs("regression", args.root.expanduser(), CLIPS))
    if len(sources) != len(CLIPS) or {src.stem for src, *_ in sources} != CLIPS:
        raise ValueError("incomplete regression split")
    guard = LoadGuard(args.load_log) if args.load_log else None
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,build,pair,wall_fps,cpu_s_per_s,rss_mib,p95_ms,p99_ms,sha256".split(","))
    args.test = "confirm"
    args.no_bframes = args.flat_b = False
    for mode in [args.mode] if args.mode else QUALITY:
        with QUALITY[mode].open() as file:
            hashes = verified(mode, csv.DictReader(file))
        args.mode = mode
        args.tools = "modes" if mode == "zero" else "aq-tree-b-rdo-angles"
        env = {"WMEDIA_BENCH_" + k: v for k, v in settings(mode).items()}
        os.environ.update(env)
        try:
            for src, width, height, fps, frames in sources:
                grid = ladder(mode, height)
                if not args.all_points:
                    grid = [grid[1 if mode == "recording" else 2]]
                for point in grid:
                    def measurements():
                        for pair, order in enumerate([(0, 1), (1, 0), (0, 1)]):
                            for side in order:
                                args.encoder = (args.control, args.candidate)[side]
                                row = tracks.measure(args, src.resolve(), height, point, True, pair,
                                                     width=width, fps=fps, frames=frames)
                                if row[-1] != hashes[src.stem, point]:
                                    raise ValueError(f"stream mismatch {args.encoder} {row[:3]}")
                                costs = [round(x, 6) for x in (*row[7:10], *row[11:13])]
                                yield [*row[:3], ("control", "candidate")[side], pair, *costs, row[-1]]

                    key = (mode, src.stem, point)
                    rows = guard.run(key, measurements) if guard else measurements()
                    for row in rows:
                        writer.writerow(row)
                        sys.stdout.flush()
        finally:
            for key in env:
                del os.environ[key]


if __name__ == "__main__":
    main()
