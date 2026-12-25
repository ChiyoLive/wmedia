"""Time two encoder builds with one frozen preset, alternating them with the reference on the same machine."""
import argparse
import csv
from pathlib import Path
from statistics import geometric_mean, median
import sys

import _common  # noqa: F401
from cpu_load import LoadGuard
import tracks

CLIPS = {f"{subject}{height}" for subject in ("camera", "game", "screen")
         for height in (720, 1080)}
FIELDS = ("kbps,wall_fps,cpu_s_per_s,rss_mib,encode_fps,p95_ms,p99_ms,execution,sha256").split(",")
BUILDS = ("control", "candidate")


def group(args, source, point, sides):
    """Yield whole rounds in forward, reverse, forward order."""
    path, width, height, fps, frames = source
    hashes = {}
    for pair in range(args.rounds):
        for side in sides[::-1] if pair % 2 else sides:
            args.encoder = args.candidate if side == "candidate" else args.control
            row = tracks.measure(args, path.resolve(), height, point, side in BUILDS, pair,
                                 width=width, fps=fps, frames=frames)
            row = dict(zip(tracks.AUDITED_HEADER, row, strict=True))
            # Threaded x264 ABR can vary between runs. Our streams must not.
            if side != "x264" and hashes.setdefault(side, row["sha256"]) != row["sha256"]:
                raise ValueError(f"unstable stream from {side}: {args.mode} {path.stem} {point}")
            yield {**row, "build": side}


def ratios(rows):
    """Divide median process throughputs measured in the same group."""
    fps = {side: median(r["wall_fps"] for r in rows if r["build"] == side)
           for side in {r["build"] for r in rows}}
    result = {"candidate/control": fps["candidate"] / fps["control"]}
    for reference in fps.keys() - set(BUILDS):
        result.update({f"{side}/{reference}": fps[side] / fps[reference] for side in BUILDS})
    return result


def describe(label, values):
    return " ".join([label, *(f"{k}={v:.3f}" for k, v in values.items())])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("control", type=Path)
    parser.add_argument("candidate", type=Path)
    parser.add_argument("--root", type=Path, default=tracks.corpus.cache_root())
    parser.add_argument("--mode", choices=tracks.MODES, help="default is all three tracks")
    parser.add_argument("--preset", choices=tracks.PRESETS, default="mac-dev4")
    parser.add_argument("--split", choices=("regression", "dev"), default="regression")
    parser.add_argument("--clip", action="append",
                        help="clip in the split, repeat for more (default: six regression inputs or all of dev)")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--all-points", action="store_true", help="time the full four-point ladder")
    parser.add_argument("--identical", action="store_true", help="fail if the two builds' streams differ")
    tracks.add_profile_options(parser)
    parser.add_argument("--no-reference", action="store_true", help="skip the external reference")
    parser.add_argument("--x264-version", metavar='"VERSION REVISION"', help="require another x264 build")
    parser.add_argument("--workers", type=int)
    parser.add_argument("--slices", type=int)
    parser.add_argument("--load-log", type=Path, help="check macOS background CPU and log attempts")
    args = parser.parse_args()
    if args.control.samefile(args.candidate):
        parser.error("provide two encoder builds")
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    modes = [args.mode] if args.mode else tracks.MODES
    args.test, args.execution, args.x264_threads = "confirm", "machine", None
    args.no_bframes = args.flat_b = False
    args.side = "candidate" if args.no_reference else "both"
    try:
        tracks.resolve_execution(args, modes)
        settings = {mode: tracks.preset(args.preset, mode, profile=args.profile) for mode in modes}
        tracks.check_control_version(args, modes)
    except ValueError as exc:
        parser.error(str(exc))
    wanted = set(args.clip or (CLIPS if args.split == "regression" else ())) or None
    sources = list(tracks.locked_inputs(args.split, args.root.expanduser(), wanted))
    if wanted and (missing := wanted - {src.stem for src, *_ in sources}):
        parser.error(f"clips outside {args.split}: {', '.join(sorted(missing))}")
    guard = LoadGuard(args.load_log) if args.load_log else None
    writer = csv.DictWriter(sys.stdout, ["mode", "clip", "point", "build", "pair", *FIELDS],
                            extrasaction="ignore", lineterminator="\n")
    writer.writeheader()
    summary = []
    for mode in modes:
        args.mode = mode
        args.tools, env = settings[mode]
        args.encoder_env = tracks.execution_env(args, env)
        reference = "openh264" if tracks.uses_openh264(args, mode) else "x264"
        sides = BUILDS if args.no_reference else (reference, *BUILDS)
        totals = []
        for source in sources:
            clip, height = source[0].stem, source[2]
            grid = tracks.ladder(mode, height)
            if not args.all_points:
                grid = [grid[1 if mode == "recording" else 2]]
            for point in grid:
                def measurements():
                    return group(args, source, point, sides)

                key = (mode, clip, point)
                rows = guard.run(key, measurements) if guard else list(measurements())
                for row in rows:
                    writer.writerow({k: round(v, 6) if isinstance(v, float) else v for k, v in row.items()})
                sys.stdout.flush()
                streams = {r["build"]: r["sha256"] for r in rows}
                same = streams["control"] == streams["candidate"]
                if args.identical and not same:
                    raise ValueError(f"streams differ: {mode} {clip} {point}")
                totals.append(ratios(rows))
                summary.append(describe(f"{mode} {clip} {point} streams={'same' if same else 'differ'}", totals[-1]))
                print(summary[-1], file=sys.stderr, flush=True)
        summary.append(describe(f"{mode} geomean of {len(totals)}",
                                {k: geometric_mean(t[k] for t in totals) for k in totals[0]}))
    # Encoder logs share stderr. Repeat all ratios after the last one.
    print("\nMedian throughput ratios", *summary, sep="\n", file=sys.stderr)


if __name__ == "__main__":
    main()
