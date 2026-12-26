"""Audit complete H.264 ladders, including failed or absent points and independent repeats."""
import argparse
from collections import defaultdict
import csv
import json
from math import isfinite
from pathlib import Path
import re
from statistics import median
import subprocess
import sys

import quality_gate
import report
import tracks
import process


# A historical repeat rule only. This list never selects inputs for a measurement.
REPEAT_ALL = {f"{subject}{height}" for subject in ("camera", "game", "screen") for height in (720, 1080)}
METRICS = tuple(f"{m}_percent" for m in quality_gate.METRICS)
FIELDS = ("mode,group,clip,content_id,category,width,height,fps,frames,points,verified,"
          "psnr_percent,ssim_percent,vmaf_percent,quality_ok,quality_issue,timed,repeated,missing_repeats,"
          "speed_passes,speed_ok,passed,min_fps,min_relative_percent,max_cpu_s_per_s,"
          "max_rss_mib,max_p99_ms,max_late_percent,min_rate_delta_percent,max_rate_delta_percent,"
          "delay_points,max_delay_frames,max_reference_delay_frames,worst_delay_delta_frames,delay_ok,"
          "quality_status,status,pointwise_matches,"
          "profile,control,control_thread_request,control_workers,control_lookahead_workers,wmedia_workers,wmedia_slices,"
          "future_frames,gop_frames").split(",")


def inputs(splits, manifest=tracks.DEFAULT, clips=None):
    """Use the manifest as the denominator even when a clip has no output."""
    pinned = tracks.locked_rows(manifest)
    rows = {k: r for k, r in pinned.items() if r["split"] in splits and (not clips or k in clips)}
    if missing := set(clips or ()) - rows.keys():
        raise ValueError(f"clips outside selected split: {', '.join(sorted(missing))}")
    return rows


def group(row):
    if row["split"] == "regression":
        return "fixed" if row["clip_id"] in REPEAT_ALL else "platform"
    return row["split"]


def speed_rows(quality, curves, timed, log):
    points = {}
    for values in report.summarize(quality, timed, curves, log):
        mode, clip, point = values[:3]
        points[mode, clip, int(point)] = dict(zip(report.GUARDED_HEADER, values, strict=True))
    return points


def repeat_points(first):
    """Repeat prior close cases and the weakest ratio per clip, plus all protocol flags."""
    required = set()
    by_clip = defaultdict(list)
    for key, r in first.items():
        mode, clip, point = key
        by_clip[mode, clip].append(key)
        if (r["repeat_recommended"] or clip in REPEAT_ALL or
                (mode == "live" and (clip == "cdef-dance" or (clip == "zero-ad" and point == 2_000_000)))):
            required.add(key)
    for keys in by_clip.values():
        required.add(min(keys, key=lambda k: (first[k]["relative_percent"], k)))
    return required


def quality_issue(values, points, sides):
    """Keep a failed encode, a saturated reference and a measured loss distinct."""
    missing = [f"missing {side}" for side, rows in sides.items()
               if {int(r["point"]) for r in rows} != points]
    if missing:
        return " / ".join(missing)
    bad = []
    for name, value in zip(quality_gate.METRICS, values, strict=True):
        if value != "n/a" and isfinite(float(value)):
            if float(value) > 10:
                bad.append(f"{name} above limit")
            continue
        invalid = []
        for side, rows in sides.items():
            if len({r["sha256"] for r in rows}) < len(rows):
                invalid.append(f"duplicate {side} stream")
                continue
            if name in quality_gate.invalid_metrics(rows):
                invalid.append(f"non-monotone {side} {name}")
        bad.extend(invalid or [f"no usable {name} overlap"])
    return " / ".join(dict.fromkeys(bad))


def delay_points(records, quality, manifest, threads):
    """Reject stale delay data even when a clip name and bitrate are reused."""
    hashes = {(r["mode"], r["clip"], r["point"], r["side"]): r["sha256"] for r in quality}
    checked = {}
    for r in records:
        m, c, point = r["mode"], r["clip"], r["point"]
        key = (m, c, int(point))
        n = int(r["frames"])
        if (m != "live" or key in checked or c not in manifest or n != int(manifest[c]["frame_count"])
                or r["x264_threads"] != threads or not re.fullmatch("[0-9a-f]{64}", r["probe_sha256"])
                or any(r[f"{s}_sha256"] != hashes.get((m, c, point, s)) for s in ("wmedia", "reference"))):
            raise ValueError(f"unexpected delay measurement {key}")
        a, b = int(r["wmedia_delay"]), int(r["reference_delay"])
        if (int(r["wmedia_pending"]) != min(n, tracks.LOOKAHEAD["live"] + 1)
                or any(not 1 <= int(r[f"{s}_pending"]) <= age + 1 <= n
                       for s, age in (("wmedia", a), ("reference", b)))):
            raise ValueError(f"invalid delay or queue depth at {key}")
        checked[key] = a, b
    return checked


def delay_policy(quality, policy):
    """A copied quality table retains the control request even without the resume directory."""
    requests = {r["execution"].split("/")[1] if r.get("execution", "").startswith("x264/") else "4"
                for r in quality if r["mode"] == "live" and r["side"] == "reference"}
    if len(requests) != 1:
        raise ValueError("missing or mixed Live control policies")
    request, = requests
    if isinstance(policy, dict) and policy.get("x264_threads", request) != request:
        raise ValueError("Live confirmation and quality thread policies differ")
    return request


def thread_settings(mode, sides, fps):
    """Show the actual policy alongside a pass, even after exporting the scorecard."""
    rows = sides["reference"] + sides["wmedia"]
    if not rows:
        return [""] * 7
    if not any("execution" in r for r in rows):
        return ["archive-4", 4, "", 4, 4, tracks.LOOKAHEAD[mode], 60]
    candidates, controls = set(), set()
    for row in rows:
        parts = tracks.execution_policy(row, fps).split("/")
        if mode == "zero" and len(parts) == 5 and parts[0] == "wmedia" and parts[-1] in ("high", "baseline"):
            parts.pop()
        if row["side"] == "wmedia" and len(parts) == 4 and parts[0] == "wmedia":
            candidates.add(tuple(parts[1:3]))
            depth = parts[3]
        elif row["side"] == "reference" and mode == "zero" and len(parts) == 5 and parts[0] == "openh264":
            controls.add((parts[1], parts[2], ""))
            depth = parts[4]
        elif row["side"] == "reference" and len(parts) == 6 and parts[0] == "x264":
            controls.add(tuple(parts[1:4]))
            depth = parts[4]
        else:
            raise ValueError("invalid execution settings")
        if int(depth) != tracks.LOOKAHEAD[mode]:
            raise ValueError("unmatched lookahead")
    if len(controls) > 1 or len(candidates) > 1:
        raise ValueError("mixed execution settings in the same curve")
    return [*next(iter(controls), ("", "", "")), *next(iter(candidates), ("", "")),
            tracks.LOOKAHEAD[mode], tracks.keyint(mode, fps)]


def score(modes, manifest, quality, curves, first, repeat, processes, delays=None):
    delays = delays or {}
    zero = report.zero_control(quality)
    zero_profile = report.zero_profile(quality)
    expected = {(m, c): set(tracks.ladder(m, int(r["height"])))
                for m in modes for c, r in manifest.items()}
    verified = defaultdict(list)
    delta = defaultdict(list)
    for r in quality:
        m, c, p, side = r["mode"], r["clip"], int(r["point"]), r["side"]
        if (m, c) not in expected or side not in ("wmedia", "reference") or p <= 0:
            raise ValueError(f"unexpected quality row {m} {c} {p} {side}")
        expected[m, c].add(p)  # include any range extensions, never replace the original ladder
        verified[m, c, side].append(r)
        if side == "wmedia" and m != "recording":  # CRF points are not bitrate targets.
            delta[m, c].append(100 * (float(r["kbps"]) * 1000 / p - 1))
    if not repeat.keys() <= first.keys():
        raise ValueError("repeat without a first measurement")
    required = repeat_points(first)
    by_clip = report.unique(curves, ["mode", "clip"])
    late = defaultdict(list)
    for run, records in enumerate(processes):
        by_point = defaultdict(list)
        for r in records:
            if r["side"] == "wmedia":
                by_point[r["mode"], r["clip"], int(r["point"])].append(int(r["late"]))
        if by_point.keys() != (first if run == 0 else repeat).keys():
            raise ValueError("summary and process coverage differ")
        for (m, c, _), values in by_point.items():
            late[m, c].append(100 * median(values) / int(manifest[c]["frame_count"]))

    for (m, c), points in sorted(expected.items()):
        source = manifest[c]
        sides = {side: verified[m, c, side] for side in ("wmedia", "reference")}
        complete = points.intersection(*({int(r["point"]) for r in rows} for rows in sides.values()))
        curve = by_clip.get((m, c), {})
        values = [curve.get(metric, "n/a") for metric in METRICS]
        issue = quality_issue(values, points, sides)
        nominal = tracks.ladder(m, int(source["height"]))
        metrics = values if all(k in curve for k in METRICS) else None
        quality_status, matches = quality_gate.decide(m, metrics, nominal, points, sides)
        quality_ok = quality_status in quality_gate.PASSES
        evidence = " ".join(f"{ref}={target or '-'}" for ref, target in matches)
        keys = {(m, c, p) for p in points}
        missed = (keys & required) - repeat.keys()
        passed = sum(k in first and k not in missed and first[k]["speed_point_ok"] and
                     (k not in repeat or repeat[k]["speed_point_ok"]) for k in keys)
        speed_ok = passed == len(points)
        rows = [s[k] for s in (first, repeat) for k in keys if k in s]
        delay = [delays[k] for k in keys if k in delays]
        delay_ok = m != "live" or (len(delay) == len(keys) and all(a <= b for a, b in delay))

        status = quality_status
        if quality_ok:
            if not speed_ok:
                status = "FAIL_SPEED"
            elif not delay_ok:
                status = "FAIL_LATENCY"

        control = zero if m == "zero" else "x264"
        profile = zero_profile if m == "zero" else "high"
        if not profile and quality_ok:
            status = "COMPARISON_ONLY"

        def extreme(f, name):
            return f((r[name] for r in rows), default="")

        yield [m, group(source), c, source["content_id"], source["category"], source["width"],
               source["height"], source["fps"], source["frame_count"], len(points), len(complete),
               *(report.display_metric(None if v == "n/a" else float(v)) for v in values),
               int(quality_ok), issue, len(keys & first.keys()), len(keys & repeat.keys()), len(missed),
               passed, int(speed_ok), int(status in quality_gate.PASSES), extreme(min, "fps"),
               extreme(min, "relative_percent"), extreme(max, "cpu_s_per_s"), extreme(max, "rss_mib"),
               extreme(max, "p99_ms"), max(late[m, c], default=""),
               min(delta[m, c], default=""), max(delta[m, c], default=""),
               len(delay) if m == "live" else "", max((a for a, _ in delay), default=""),
               max((b for _, b in delay), default=""), max((a - b for a, b in delay), default=""),
               int(delay_ok) if m == "live" else "", quality_status, status, evidence, profile, control,
               *thread_settings(m, sides, tracks.rate(source["fps"]))]


def main(argv=None, prog=None):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("directory", type=Path, help="quality.csv plus timing and repeat CSVs and load logs")
    parser.add_argument("--bd", type=Path, default=process.binary("examples/track_bd"))
    parser.add_argument("--mode", action="append", choices=tracks.MODES)
    parser.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    parser.add_argument("--input", dest="clip", action="append", help="score only these clips, default the whole split")
    parser.add_argument("--split", action="append", choices=("regression", "dev", "validation"))
    args = parser.parse_args(argv)
    if (args.directory / "run.json").is_file():
        run, _ = report.completed(args.directory)
        if run["action"] != "accept":
            parser.error("a screen cannot certify a product")
        control = run["control"]
        named = control["inputs"]
        splits = {row["split"] for row in named.values()}
        if ((args.split and set(args.split) != splits) or (args.clip and set(args.clip) != set(named))
                or (args.mode and args.mode != [control["mode"]])):
            parser.error("the scorecard must cover exactly the original selection")
        args.mode = [control["mode"]]
        manifest = inputs(splits, args.manifest, named)
        if any(any(manifest[n][k] != v for k, v in row.items()) for n, row in named.items()):
            parser.error("selected input metadata differs from the original lock")
    else:
        if not args.split:
            parser.error("archived runs without run.json require --split")
        manifest = inputs(args.split, args.manifest, args.clip)
    if not manifest:
        parser.error("no matching clips")
    result = list(evaluate(args.directory, args.mode or ("zero", "live"), manifest, args.bd))
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(FIELDS)
    out.writerows(result)


def evaluate(folder, modes, manifest, integrator):
    """Recalculate every gate from the measurement CSVs, including on a media-free host."""
    quality = list(report.rows(folder / "quality.csv"))
    bd = subprocess.check_output([integrator, "--full-precision", folder / "quality.csv"], text=True)
    curves = list(csv.DictReader(bd.splitlines()))
    processes, summaries = [], []
    for name in ("timing", "repeat"):
        records = list(report.rows(folder / f"{name}.csv"))
        processes.append(records)
        summaries.append(speed_rows(quality, curves, records, report.rows(folder / f"{name}-load.csv")))
    path = folder / "delay.csv"
    delays = {}
    if path.exists():
        stamp = folder / ".runs" / "inputs.json"
        policy = json.loads(stamp.read_text())[1] if stamp.exists() else {}
        delays = delay_points(report.rows(path), quality, manifest, delay_policy(quality, policy))
    for row in score(modes, manifest, quality, curves, *summaries, processes, delays):
        yield [round(v, 3) if isinstance(v, float) else v for v in row]
