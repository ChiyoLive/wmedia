"""Run resumable, load-guarded comparisons for a frozen quality table."""
import argparse
import csv
import json
from pathlib import Path
import shutil
import subprocess
import sys
from types import SimpleNamespace

import _common  # noqa: F401
import cpu_load
from cpu_load import BusyHost, LoadGuard
import quality_gate
import report
import scorecard
import tracks
import process


def measurements(args, source, point, hashes):
    """Never retry a changed bitstream or an encoder error, even under load."""
    src, width, height, fps, frames = source
    for i, ours in enumerate((False, True, True, False, False, True)):
        row = tracks.measure(args, src.resolve(), height, point, ours, i // 2,
                             width=width, fps=fps, frames=frames)
        if (ours or tracks.uses_openh264(args, args.mode)) and row[-1] != hashes[row[3]]:
            raise ValueError(f"stream hash mismatch: {row[:4]}")
        # Compare the two process medians before rounding.
        yield row


def guarded(guard, key, run, retries, busy):
    for attempt in range(retries + 1):
        try:
            return guard.run(key, run)
        except BusyHost as exc:
            print(exc, file=sys.stderr, flush=True)
            with busy.open("a") as f:
                print(exc, file=f)
            if attempt == retries:
                raise


def write(path, header, rows):
    tmp = path.with_suffix(".tmp")
    with tmp.open("w") as f:
        out = csv.writer(f, lineterminator="\n")
        out.writerow(header)
        out.writerows(rows)
    tmp.replace(path)


def checkpoints(work, ordered, run, retries, busy, label, header=tracks.HEADER):
    """Checkpoint an accepted group atomically. Audit all attempts on every resume."""
    work.mkdir(parents=True, exist_ok=True)
    timed = []
    for i, key in enumerate(ordered):
        mode, clip, point = key
        path = work / f"{mode}-{clip}-{point}.csv"
        if not path.exists():
            # A restart leaves all previous load attempts available for the audit.
            index = 0
            while (log := path.with_suffix(f".{index}.load")).exists():
                index += 1
            guard = LoadGuard(log)
            rows = guarded(guard, key, lambda: run(key), retries, busy)
            write(path, header, rows)
            print(label, i + 1, len(ordered), *key, flush=True)
        timed.extend(report.rows(path))
    logs = [r for path in sorted(work.glob("*.load")) for r in report.rows(path)]
    return timed, logs


def sweep(folder, stage, keys, sources, configs, verified, quality, curves, retries):
    def run(key):
        mode, clip, point = key
        return measurements(configs[mode], sources[clip], point, verified[key])

    ordered = sorted(keys, key=lambda k: (k[1], -k[2], k[0]))
    header = tracks.AUDITED_HEADER if "execution" in quality[0] else tracks.HEADER
    timed, logs = checkpoints(folder / ".runs" / stage, ordered, run, retries,
                              folder / f"{stage}-busy.log", stage, header)
    summary = scorecard.speed_rows(quality, curves, timed, logs)
    if summary.keys() != set(ordered):
        raise ValueError(f"wrong {stage} coverage")
    write(folder / f"{stage}.csv", header, (r.values() for r in timed))
    write(folder / f"{stage}-load.csv", logs[0], (r.values() for r in logs))
    return summary


def quality_hashes(quality):
    verified = {}
    for row in quality:
        mode, clip, point, side = row["mode"], row["clip"], int(row["point"]), row["side"]
        if mode not in tracks.MODES or side not in ("wmedia", "reference") or len(row["sha256"]) != 64:
            raise ValueError(f"unexpected quality record {mode} {clip} {point} {side}")
        entry = verified.setdefault((mode, clip, point), {})
        if side in entry:
            raise ValueError(f"duplicate quality record {mode} {clip} {point} {side}")
        entry[side] = row["sha256"]
    return verified


def time_points(folder, sources, configs, quality, curves, retries, *, screen=False):
    """All six trials stay together. A screen can never produce an acceptance scorecard."""
    verified = quality_hashes(quality)
    keys = [k for k, sides in verified.items() if len(sides) == 2]
    if not keys:
        raise ValueError("no verified pairs")
    common = (sources, configs, verified, quality, curves, retries)
    if screen:
        chosen = [(mode, clip, tracks.screen_point(mode, source[2]))
                  for mode in configs for clip, source in sources.items()]
        if not set(chosen) <= set(keys):
            raise ValueError("missing quality measurements for a speed screen")
        return sweep(folder, "screen", chosen, *common)
    first = sweep(folder, "timing", keys, *common)
    sweep(folder, "repeat", scorecard.repeat_points(first), *common)
    return first


def main(argv=None, prog=None):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("directory", type=Path, help="separate directory per preset containing quality.csv")
    parser.add_argument("--split", action="append", required=True, choices=tracks.selection.DEVELOPMENT)
    parser.add_argument("--preset", choices=tracks.PRESETS, required=True)
    parser.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    parser.add_argument("--root", type=Path, default=tracks.corpus.cache_root())
    parser.add_argument("--encoder", type=Path, default=process.binary())
    parser.add_argument("--bd", type=Path, default=process.binary("examples/track_bd"))
    tracks.add_profile_options(parser)
    tracks.add_execution_options(parser)
    parser.add_argument("--busy-retries", type=int, default=0, help="retry only after load-guard timeouts")
    args = parser.parse_args(argv)
    if args.busy_retries < 0 or len(args.split) != len(set(args.split)):
        parser.error("need distinct splits and a nonnegative retry count")
    folder = args.directory
    table = folder / "quality.csv"
    quality = list(report.rows(table))
    verified = quality_hashes(quality)
    configs = {}
    files = [args.encoder, args.bd, table, tracks.PRESETS[args.preset], args.manifest,
             args.manifest.with_suffix(".lock.csv")]
    modes = sorted({m for m, _, _ in verified})
    valid = scorecard.inputs(args.split, args.manifest)
    if not verified or any(clip not in valid for _, clip, _ in verified):
        parser.error("empty quality table or unexpected split")
    try:
        tracks.resolve_execution(args, modes)
        tracks.check_execution(args, quality, {c: tracks.rate(r["fps"]) for c, r in valid.items()})
        tracks.check_control_version(args, modes)
    except ValueError as exc:
        parser.error(str(exc))
    for mode in modes:
        files.append(args.openh264 if tracks.uses_openh264(args, mode) else Path(shutil.which("x264") or "x264"))
        tools, env = tracks.preset(args.preset, mode, profile=args.profile)
        env = tracks.execution_env(args, env)
        configs[mode] = SimpleNamespace(mode=mode, tools=tools, encoder_env=env, test="confirm",
                                        encoder=args.encoder, openh264=args.openh264, profile=args.profile,
                                        x264_threads=args.x264_threads, execution=args.execution,
                                        workers=args.workers, slices=args.slices,
                                        no_bframes=False, flat_b=False)
    # A changed driver or repeat policy also starts a different experiment.
    files.extend(Path(module.__file__) for module in (tracks, tracks.corpus, tracks.process, report, scorecard, quality_gate))
    files.extend((Path(__file__), Path(cpu_load.__file__)))
    policy = {k: getattr(args, k) for k in ("execution", "x264_threads", "workers", "slices", "profile")}
    digest = [sorted(args.split), policy, *[tracks.corpus.digest(p) for p in files]]
    work = folder / ".runs"
    work.mkdir(exist_ok=True)
    stamp = work / "inputs.json"
    if stamp.exists() and json.loads(stamp.read_text()) != digest:
        raise ValueError("cannot resume with different inputs or binaries")
    stamp.write_text(json.dumps(digest))
    sources = {s[0].stem: s for split in args.split
               for s in tracks.locked_inputs(split, args.root.expanduser(), {c for _, c, _ in verified},
                                             manifest=args.manifest)}
    bd = subprocess.check_output([args.bd, "--full-precision", table], text=True)
    curves = list(csv.DictReader(bd.splitlines()))
    # The scorecard retains all missing points as failures. Time only verified pairs.
    time_points(folder, sources, configs, quality, curves, args.busy_retries)
