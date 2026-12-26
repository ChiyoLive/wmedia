"""Run the H.264 product protocol for one mode/profile and an explicit selection."""
import argparse
from contextlib import redirect_stderr
from copy import copy
import json
from pathlib import Path
import shutil

import _common  # noqa: F401
import confirm
import corpus
import cpu_load
import join_quality
import live_delay
import process
import quality_gate
import records
import report
import scorecard
import selection
import tracks


STATUS_FIELDS = ("clip category frames points verified psnr_percent ssim_percent vmaf_percent "
                 "quality_status quality_issue pointwise_matches profile control").split()


def write_json(path, data):
    temporary = path.with_suffix(".tmp")
    temporary.write_text(json.dumps(data, indent=2, sort_keys=True) + "\n", encoding="utf-8")
    temporary.replace(path)


def identity(args, manifest):
    """Inputs that must be unchanged on resume. Keep the control independent of the candidate."""
    version = records.versions(args)
    controller = args.openh264 or Path(shutil.which("x264") or "x264")
    modules = (tracks, selection, corpus, process, quality_gate, confirm, live_delay, report,
               scorecard, join_quality, cpu_load)
    inputs = {name: {key: row[key] for key in ("split", "width", "height", "fps", "frame_count", "pixel_sha256")}
              for name, row in manifest.items()}
    reference = {"mode": args.mode, "profile": args.profile, "machine": process.machine(),
                 "platform": version["platform"], "cpus": process.available_cpus(),
                 "name": "openh264" if args.openh264 else "x264", "sha256": corpus.digest(controller),
                 "version": "2.7.0" if args.openh264 else tracks.X264_VERSION,
                 "threads": "auto" if args.openh264 else args.x264_threads,
                 "ffmpeg": version["ffmpeg"], "ffmpeg_sha256": version["ffmpeg_sha256"],
                 "inputs": inputs, "protocol": corpus.digest(Path(tracks.__file__))}
    if args.mode == "live":
        reference["ffprobe_sha256"] = corpus.digest(Path(shutil.which("ffprobe") or "ffprobe"))
    return {"schema": 2, "action": args.action, "control": reference,
            "commit": version["wmedia"], "build": version["build"], "binary_sha256": version["binary_sha256"],
            "preset": args.preset, "preset_sha256": corpus.digest(tracks.PRESETS[args.preset]),
            "workers": args.workers, "slices": args.slices, "bd_sha256": corpus.digest(args.bd),
            "manifest_sha256": corpus.digest(args.manifest),
            "lock_sha256": corpus.digest(args.manifest.with_suffix(".lock.csv")),
            "driver_sha256": {p.name: corpus.digest(p) for p in [Path(__file__), *(Path(m.__file__) for m in modules)]}}


def read_controls(folder, control):
    """Reuse only nominal points of a completed run with the same actual control and pixels."""
    if not folder:
        return {}, None
    meta, done = report.completed(folder)
    if meta["control"] != control:
        raise ValueError("reference run differs in profile, inputs, machine, tools or thread policy")
    path = folder / "quality.csv"
    digest = done["quality_sha256"]
    nominal = {(name, str(point)) for name, row in control["inputs"].items()
               for point in tracks.ladder(control["mode"], int(row["height"]))}
    rows = report.unique((r for r in report.rows(path) if r["side"] == "reference"
                          and (r["clip"], r["point"]) in nominal), ["clip", "point"])
    if rows.keys() != nominal or any(r["mode"] != control["mode"] for r in rows.values()):
        raise ValueError("incomplete reference ladder")
    return rows, digest


def prepare(folder, settings, resume):
    stamp = folder / "run.json"
    if resume:
        if (folder / "outcome.json").exists():
            raise ValueError("run already complete, choose a new --output")
        if json.loads(stamp.read_text()) != settings:
            raise ValueError("cannot resume with different settings, inputs, tools or binaries")
    else:
        folder.mkdir(parents=True, exist_ok=True)
        if any(folder.iterdir()):
            raise ValueError("use an empty --output directory or --resume an interrupted run")
        write_json(stamp, settings)
    (folder / ".runs" / "quality").mkdir(parents=True, exist_ok=True)


def quality_pair(args, source, point, control=None):
    """Checkpoint the pair only after both independent decode checks succeed."""
    path, width, height, fps, frames = source
    key = (args.mode, path.stem, str(point))
    destination = args.directory / ".runs" / "quality" / ("-".join(key) + ".csv")
    if not destination.exists():
        rows = []
        for ours in (False, True):
            if not ours and control is not None:
                rows.append([control[k] for k in tracks.AUDITED_HEADER])
                continue
            row = tracks.measure(args, path.resolve(), height, point, ours, 0, width=width, fps=fps, frames=frames)
            rows.append([round(x, 6) if isinstance(x, float) else x for x in row])
        confirm.write(destination, tracks.AUDITED_HEADER, rows)
    rows = list(report.rows(destination))
    if ([r["side"] for r in rows] != ["reference", "wmedia"]
            or any((r["mode"], r["clip"], r["point"]) != key or r["wall_fps"] or r["pair"] != "0"
                   or len(r["sha256"]) != 64 for r in rows)):
        raise ValueError(f"invalid quality checkpoint for {key}")
    if control is not None and rows[0] != control:
        raise ValueError(f"reference changed for {key}")
    tracks.check_execution(args, rows, {path.stem: fps})
    return rows


def quality_ladders(args, manifest, sources, controls):
    """Start with the nominal ladder. Both sides run each extension planned from it."""
    args = copy(args)
    args.test = "quality"
    folder = args.directory
    for split in sorted({row["split"] for row in manifest.values()}):
        base = folder / f"{args.mode}-{split}"
        original, extra = [], []
        with base.with_suffix(".log").open("a") as log, redirect_stderr(log):
            for name, source in sources.items():
                if manifest[name]["split"] != split:
                    continue
                grid = tracks.ladder(args.mode, source[2])
                sides = {"reference": [], "wmedia": []}
                for point in grid:
                    print("quality", args.mode, name, point, flush=True)
                    for row in quality_pair(args, source, point, controls.get((name, str(point)))):
                        sides[row["side"]].append(row)
                        original.append(row.values())
                extension = quality_gate.extension(args.mode, grid, sides)
                if extension is not None:
                    print("extension", args.mode, name, extension, flush=True)
                    extra.extend(row.values() for row in quality_pair(args, source, extension))
        confirm.write(base.with_suffix(".csv"), tracks.AUDITED_HEADER, original)
        confirm.write(folder / f"extension-{split}.csv", tracks.AUDITED_HEADER, extra)
    join_quality.assemble(folder, manifest, [args.mode], args.bd)
    verified = folder / ".runs" / "verified.sha256"
    if verified.exists():
        corpus.digest(folder / "quality.csv", verified.read_text().strip())
    else:
        verified.write_text(corpus.digest(folder / "quality.csv"))
    quality = list(report.rows(folder / "quality.csv"))
    curves = list(report.rows(folder / "curves.csv"))
    if list(report.rows(folder / "failures.csv")):
        raise ValueError("unverified measurements in the quality ladder")
    statuses = [dict(zip(scorecard.FIELDS, row, strict=True)) for row in
                scorecard.score([args.mode], manifest, quality, curves, {}, {}, [])]
    confirm.write(folder / "quality_status.csv", STATUS_FIELDS, ([r[k] for k in STATUS_FIELDS] for r in statuses))
    return quality, curves, statuses


def run(args):
    selection.require(args)
    manifest = selection.clips("video", args.manifest, args.split, args.input)
    if any(int(row["frame_count"]) < 41 for row in manifest.values()):
        raise ValueError("the track protocol requires at least 41 frames per input")
    args.execution, args.x264_version, args.side = "machine", None, "both"
    args.test, args.no_bframes, args.flat_b = "confirm", False, False
    args.encoder = args.bin
    tracks.resolve_execution(args, [args.mode])
    tracks.check_control_version(args, [args.mode])
    args.tools, env = tracks.preset(args.preset, args.mode, profile=args.profile)
    args.encoder_env = tracks.execution_env(args, env)
    folder = args.directory
    settings = identity(args, manifest)
    controls, digest = read_controls(args.reference_run, settings["control"])
    settings["shared_quality_sha256"] = digest
    if controls:
        tracks.check_execution(args, controls.values(), {n: tracks.rate(r["fps"]) for n, r in manifest.items()})
    sources = tracks.selected_sources(manifest, args.root, args.manifest)
    prepare(folder, settings, args.resume)
    quality, curves, statuses = quality_ladders(args, manifest, sources, controls)

    delays = {}
    if args.mode == "live":
        with (folder / "delay.log").open("a") as log, redirect_stderr(log):
            live_delay.probe(copy(args), report.unique(quality, ("clip", "point", "side")), sources)
        delays = scorecard.delay_points(report.rows(folder / "delay.csv"), quality, manifest, args.x264_threads)

    screen = args.action == "screen"
    with (folder / f"{args.action}.log").open("a") as log, redirect_stderr(log):
        first = confirm.time_points(folder, sources, {args.mode: args}, quality, curves, args.busy_retries, screen=screen)
    confirm.write(folder / "summary.txt", report.GUARDED_HEADER, (r.values() for r in first.values()))
    outcome = {"action": args.action, "mode": args.mode, "profile": args.profile, "inputs": len(manifest),
               "quality_passes": sum(r["quality_status"] in quality_gate.PASSES for r in statuses),
               "first_speed_passes": sum(r["speed_point_ok"] for r in first.values()), "first_speed_points": len(first),
               "delay_misses": sum(a > b for a, b in delays.values()),
               "quality_sha256": corpus.digest(folder / "quality.csv"), "run_sha256": corpus.digest(folder / "run.json")}
    if not screen:
        results = list(scorecard.evaluate(folder, [args.mode], manifest, args.bd))
        confirm.write(folder / "scorecard.csv", scorecard.FIELDS, results)
        passed = sum(row[scorecard.FIELDS.index("passed")] for row in results)
        outcome.update(accepted=passed == len(manifest), passed=passed)
    files = report.evidence_files(args.action, args.mode)
    outcome["evidence"] = {name: corpus.digest(folder / name) for name in files}
    write_json(folder / "outcome.json", outcome)
    print(json.dumps(outcome, sort_keys=True), flush=True)
    if not screen and not outcome["accepted"]:
        raise SystemExit(1)


def main(argv, prog, *, action):
    parser = argparse.ArgumentParser(prog=prog, description=(
        "Screen verified quality and one speed point per input. This cannot certify a product."
        if action == "screen" else "Measure all points and required repeats. Every selected input must pass."))
    selection.add(parser, raw=True)
    parser.add_argument("--mode", choices=tracks.MODES, required=True)
    tracks.add_profile_options(parser)
    parser.add_argument("--output", dest="directory", type=Path, required=True, help="fresh directory for this run")
    parser.add_argument("--resume", action="store_true", help="resume an interrupted run with identical arguments")
    parser.add_argument("--reference-run", type=Path, help="reuse identical verified nominal control measurements")
    parser.add_argument("--preset", choices=tracks.PRESETS, default="mac-dev4")
    parser.add_argument("--bin", type=Path, default=process.binary())
    parser.add_argument("--bd", type=Path, default=process.binary("examples/track_bd"))
    parser.add_argument("--busy-retries", type=int, default=0)
    parser.add_argument("--workers", type=int, help="wmedia workers, default available CPUs up to 255")
    parser.add_argument("--slices", type=int, help="wmedia slices, default worker count up to 16")
    parser.add_argument("--x264-threads", type=tracks.thread_count, help="default auto")
    parser.add_argument("--reference-cache", type=Path, help="cache verified Live delay probes")
    parser.set_defaults(action=action, save=False)
    args = parser.parse_args(argv)
    if args.busy_retries < 0:
        parser.error("--busy-retries must be non-negative")
    if args.reference_cache and args.mode != "live":
        parser.error("only Live uses delay probes")
    run(args)
