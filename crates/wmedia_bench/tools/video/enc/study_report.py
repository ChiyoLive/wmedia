"""Audit saved checkpoints offline. Optionally replay verified streams for isolated peak RSS."""
from collections import Counter, defaultdict
import argparse
import csv
import json
import math
from pathlib import Path
import re
from statistics import median
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import _common  # noqa: F401
import corpus
import cpu_load
import ipreport
import report
import selection
import study
import tracks


METRICS = ("psnr", "ssim", "vmaf")
SPEED = ("fps", "slowest", "ms", "cores", "rss", "kbps")
POINTS = ("clip,mode,streams,encoder,rc,point,status,kbps,psnr,ssim,vmaf,threads,slices_per_frame,"
          "sps,idrs,decoded,lookahead,reorder,delay,pending,first_over,debt,sha256,fps,min_fps,max_fps,slowest,"
          "min_slowest,cpu_ms,cores,rss_mib,timed_kbps,p50_ms,p99_ms,late_pct,worst_late_pct,realtime").split(",")
CURVES = ("clip,mode,streams,encoder,reference,psnr_pct,ssim_pct,vmaf_pct,"
          "vmaf_status,vmaf_coverage_pct").split(",")
SUMMARY = ("cpu,series,clip,mode,streams,encoder,rc,point,status,kbps,timed_kbps,psnr,ssim,vmaf,"
           "fps,min_fps,max_fps,slowest,min_slowest,cpu_ms,cores,rss_mib,isolated_rss_mib,p50_ms,p99_ms,late_pct,"
           "worst_late_pct,realtime,threads,slices_per_frame,sps,lookahead,reorder,delay,idrs,decoded,debt,"
           "points,failed_points,overdrafts,peak_debt_bits,"
           "reference,psnr_pct,ssim_pct,vmaf_pct,vmaf_status,vmaf_coverage_pct").split(",")


def check_quality(q, group, engine):
    mode = group["mode"]
    if mode == "recording":
        rc = "crf" if engine.startswith(("wmedia-", "x264-")) else "qp"
    else:
        rc = "qp" if mode.endswith("-qp") else "abr"
    if q["rc"] != rc:
        raise ValueError("unexpected rate control")
    if q["status"] == "failed" and q.get("error"):
        return False
    if (q["status"] != "ok" or not re.fullmatch("[a-f0-9]{64}", q["sha256"]) or
            not all(math.isfinite(q[k]) for k in (*METRICS, "kbps")) or q["kbps"] <= 0 or
            not 0 <= q["ssim"] < 1 or not 0 <= q["vmaf"] <= 100 or
            not re.fullmatch("(42|4d|64)[a-f0-9]{4}", q["sps"]) or
            not 1 <= q["idrs"] <= group["frames"] or q["slices"] < group["frames"] or
            q["decoded"] != group["frames"]):
        raise ValueError("incorrect quality checkpoint")
    if mode in study.IP and (q["slices"] != group["frames"] or q["threads"] != 1 or q["lookahead"] != 0):
        raise ValueError("invalid single-worker control")
    if rc == "abr":
        first = q["first_over"]
        if (q["debt"] < 0 or (first is None) != (q["debt"] == 0) or
                (first is not None and not 0 <= first < group["frames"])):
            raise ValueError("invalid rate debt")
    return True


def timing(rows, engines, rounds, *, paced=False):
    order = [(engine, i + 1) for i in range(rounds)
             for engine in (engines if i % 2 == 0 else reversed(engines))]
    if [(r["key"], r["trial"]) for r in rows] != order:
        raise ValueError("incomplete or out-of-order trials")
    grouped = defaultdict(list)
    for r in rows:
        if paced:
            if (r["samples"] <= 0 or not 0 <= r["late"] / r["samples"] <= r["worst_late"] <= 1 or
                    not 0 <= r["p50"] <= r["p99"] < math.inf):
                raise ValueError("invalid paced observation")
        elif not all(0 < r[k] < math.inf for k in SPEED) or r["slowest"] > r["fps"] * 1.001:
            raise ValueError("invalid timing")
        grouped[r["key"]].append(r)
    return grouped


def point(group, name, q, trials, paced):
    row = dict(clip=group["clip"], mode=group["mode"], streams=group["streams"],
               encoder=name, point=group["point"], rc=q["rc"], status=q["status"])
    if q["status"] != "ok":
        return row
    row.update({k: q[k] for k in POINTS if k in q})
    row["slices_per_frame"] = q["slices"] / group["frames"]
    if trials:
        times = [t["fps"] for t in trials]
        row.update(min_fps=min(times), max_fps=max(times), min_slowest=min(t["slowest"] for t in trials))
        for k, field in zip(SPEED, ("fps", "slowest", "cpu_ms", "cores", "rss_mib", "timed_kbps")):
            row[field] = median(t[k] for t in trials)
    if paced:
        if any(r["samples"] != group["frames"] * group["streams"] for r in paced):
            raise ValueError("paced run dropped or added frames")
        row.update(p50_ms=median(r["p50"] for r in paced), p99_ms=median(r["p99"] for r in paced),
                   late_pct=100 * median(r["late"] / r["samples"] for r in paced),
                   worst_late_pct=100 * max(r["worst_late"] for r in paced))
        if group["mode"] in ("zero", "baseline"):
            # Require every trial to meet the native cadence, even the slowest stream.
            row["realtime"] = int(row["worst_late_pct"] <= 1 and
                                  row["min_slowest"] >= float(corpus.rate(group["fps"])))
    return row


def check_group(g, path, locked):
    name, mode, streams, p = key = (g["clip"], g["mode"], g["streams"], g["point"])
    src = locked.get(name)
    if (not src or src["split"] not in (*selection.DEVELOPMENT, "comparison") or
            any(g[k] != src[k] for k in ("split", "category", "tags", "fps")) or
            g["content"] != src["content_id"] or g["frames"] != int(src["frame_count"]) or
            g["input_sha256"] != src["pixel_sha256"] or g["size"] != "{width}x{height}".format(**src)):
        raise ValueError(f"{name} differs from locked study input")
    if (path.stem != ".".join(map(str, key)) or mode not in study.IP + study.PRODUCT or
            streams not in (1, 2, 4, 8, 16) or (streams > 1 and mode not in ("baseline", "zero")) or
            (g["paced"] and (not g["timed"] or mode not in ("baseline", "zero", "live")))):
        raise ValueError(f"invalid study group {path}")
    if not any(g["engines"] == [f"{e}-{v}" for e, v in study.variants(mode, extended)]
               for extended in ([False, True] if mode in study.PRODUCT else [False])):
        raise ValueError(f"unexpected comparison panel at {path}")
    return key


def check_load(folder, needed):
    accepted = Counter()
    for path in folder.glob("load-*.csv"):
        for r in report.rows(path):
            if r["accepted"] == "0":
                continue
            if (r["accepted"] != "1" or not 0 <= float(r["before_cores"]) <= cpu_load.PREFLIGHT_LIMIT
                    or not 0 <= float(r["background_cores"]) <= cpu_load.GROUP_LIMIT
                    or not 0 <= float(r["peak_run_cores"]) <= cpu_load.RUN_LIMIT):
                raise ValueError(f"invalid load acceptance in {path}")
            accepted[r["mode"], r["clip"], int(r["point"])] += 1
    # A completed guard may have been interrupted just before its JSON was saved.
    if needed - accepted:
        raise ValueError(f"missing load acceptance in {folder}")


def matched(path, g, data, rounds, needed):
    record = json.loads(path.read_text())
    target = record["target"]
    selected = record["selected"]
    if not 0 < target < 100 or set(selected) - set(data) or set(record["extra"]) - set(data):
        raise ValueError("invalid quality match")
    valid = [name for name in g["engines"] if name in selected]
    trials = timing(record["trials"], valid, rounds)
    if valid:
        needed["match", g["clip"], target] += 1
    for name in g["engines"]:
        candidates = data[name].copy()
        extras = record["extra"].get(name, {})
        if len(extras) > 4:
            raise ValueError("too many search points")
        for p, q in extras.items():
            if int(p) in candidates or not 12 <= int(p) <= 47:
                raise ValueError("invalid search point")
            if check_quality(q, g, name):
                candidates[int(p)] = q
        close = {p: abs(q["vmaf"] - target) for p, q in candidates.items() if q["status"] == "ok"}
        best = None
        if close and min(close.values()) <= 1 and all(q["status"] == "ok" for q in data[name].values()):
            best = min(close, key=lambda p: (close[p], p))
        if best != selected.get(name):
            raise ValueError(f"not the closest measured match at {path}")
        if best is None:
            yield dict(clip=g["clip"], mode="recording", streams=1, encoder=name,
                       target=target, status="unmatched")
        else:
            yield dict(target=target, **point(dict(g, point=best), name, candidates[best], trials[name], []))


def read(folders, locked, screen):
    machine = None
    points, matches, groups = [], [], {}
    for folder in folders:
        run = json.loads((folder / "run.json").read_text())
        if (run["protocol"] != study.PROTOCOL or run["rounds"] < 3 or not run.get("drivers") or
                (machine is not None and machine != run)):
            raise ValueError(f"incompatible study runs at {folder}")
        machine = run
        needed, local = Counter(), {}
        for path in sorted(folder.glob("*.json")):
            if path.name == "run.json" or path.name.endswith(".match.json"):
                continue
            raw = json.loads(path.read_text())
            g, quality = raw["group"], raw["quality"]
            name, mode, streams, p = check_group(g, path, locked)
            key = name, mode, streams
            if set(quality) != set(g["engines"]):
                raise ValueError(f"incomplete comparison at {path}")
            valid = [engine for engine in g["engines"] if check_quality(quality[engine], g, engine)]
            times = timing(raw.get("trials", []), valid if g["timed"] else [], run["rounds"])
            paced = timing(raw.get("paced", []), valid if g["paced"] else [], run["rounds"], paced=True)
            needed[mode, name, p] += int(bool(times)) + int(bool(paced))
            prev, data = local.setdefault(key, (g, defaultdict(dict)))
            if prev["engines"] != g["engines"] or key in groups:
                raise ValueError(f"duplicate or mixed panel at {path}")
            for engine in g["engines"]:
                data[engine][p] = quality[engine]
                points.append(point(g, engine, quality[engine], times[engine], paced[engine]))
        if not local:
            raise ValueError(f"no study measurements at {folder}")
        for key, (g, data) in local.items():
            name, mode, streams = key
            grid = study.ladder(mode, int(locked[name]["height"]))
            if screen:
                grid = [grid[1 if mode == "recording" else 2]]
            if any(set(curve) != set(grid) for curve in data.values()):
                raise ValueError(f"incomplete ladder for {key}")
            groups[key] = data
        for path in sorted(folder.glob("*.match.json")):
            key = path.name.removesuffix(".match.json"), "recording", 1
            if key not in local or screen:
                raise ValueError(f"unpaired quality match at {path}")
            matches.extend(matched(path, *local[key], run["rounds"], needed))
        check_load(folder, needed)
    return machine, points, matches, groups


def vmaf_range(reference, candidate):
    """Describe the interval behind the VMAF result. Never extend or repair a curve."""
    bounds = []
    for side, data in (("reference", reference), ("candidate", candidate)):
        if any(q["status"] != "ok" for q in data.values()):
            return f"{side}_failed", None
        points = sorted((q["vmaf"], q["kbps"]) for q in data.values())
        if len(points) < 4 or any(a >= b or x >= y for (a, x), (b, y) in zip(points, points[1:])):
            return f"{side}_nonmonotonic", None
        bounds.append((points[0][0], points[-1][0]))
    (lo, hi), (a, b) = bounds
    span = min(hi, b) - max(lo, a)
    return ("ok", 100 * span / (hi - lo)) if span > 0 else ("disjoint", 0)


def curves(bd, groups):
    references = defaultdict(dict)
    for key, data in groups.items():
        reference = "x264-medium" if key[1] == "recording" else "x264-veryfast"
        references[reference][key] = data
    for ref, items in references.items():
        eligible = {}
        for key, data in items.items():
            complete = {k: curve for k, curve in data.items() if all(q["status"] == "ok" for q in curve.values())}
            if ref in complete and len(complete) >= 2:
                eligible[key] = complete
        rates = ipreport.curves(bd, eligible, ref) if eligible else {}
        for key, data in items.items():
            for name in data:
                if name != ref:
                    values = rates.get((key, name), ["n/a"] * len(METRICS))
                    status, coverage = vmaf_range(data[ref], data[name])
                    if (values[-1] != "n/a") != (status == "ok"):
                        raise ValueError(f"VMAF interval disagrees with the integrator for {key} {name}")
                    yield dict(clip=key[0], mode=key[1], streams=key[2], encoder=name, reference=ref,
                               vmaf_status=status, vmaf_coverage_pct=coverage,
                               **{k + "_pct": v for k, v in zip(METRICS, values, strict=True)})


def summary(machine, groups, points, comparisons, matches, locked, screen):
    """One anchor per encoder, retaining failures and curve coverage for the whole panel."""
    rates = report.unique(comparisons, CURVES[:4])
    for r in points + matches:
        clip, mode, streams, encoder = key = tuple(r[k] for k in CURVES[:4])
        data = groups[clip, mode, streams]
        if "target" in r:
            series = f"vmaf{r['target']}"
        else:
            grid = study.ladder(mode, int(locked[clip]["height"]))
            if r["point"] != grid[1 if mode == "recording" else 2]:
                continue
            if len(data) > len(list(study.variants(mode, False))):
                series = "presets"
            elif mode in study.IP:
                series = "serial"
            elif locked[clip]["tags"].startswith("extended;"):
                series = "extended"
            else:
                series = "screen" if screen else "main"
        row = dict(cpu=machine["cpu"], series=series)
        row.update({k: r[k] for k in SUMMARY if k in r})
        if "target" not in r:
            ok = [q for q in data[encoder].values() if q["status"] == "ok"]
            row["points"] = len(ok)
            # A good timing point can coexist with an incomplete quality curve.
            # Never copy local paths or raw stderr to the public table.
            row["failed_points"] = " ".join(
                str(p) for p, q in sorted(data[encoder].items()) if q["status"] != "ok")
            if ok and r["rc"] == "abr":
                row["overdrafts"] = sum(q["debt"] > 0 for q in ok)
                row["peak_debt_bits"] = max(q["debt"] for q in ok)
            row.update(rates.get(key, {}))
            for metric in METRICS:
                field = metric + "_pct"
                if row.get(field, "n/a") != "n/a":
                    row[field] = float(row[field])
        yield {k: f"{v:.9g}" if isinstance(v, float) else v for k, v in row.items()}


def write(path, header, rows):
    with path.open("x", newline="") as f:
        writer = csv.DictWriter(f, header, lineterminator="\n")
        writer.writeheader()
        for row in rows:
            # Checkpoints key engines by their product defaults. The I/P
            # control actually uses ipbench's untuned one-slice modes.
            if row["mode"] in study.IP and row["encoder"].startswith("wmedia-"):
                row = dict(row, encoder="wmedia-modes")
            writer.writerow(row)


def isolated_rss(case, checked):
    """GNU time starts a fresh child with a small launcher, outside the timed rounds."""
    cmd, env = case.command()
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        with (cwd / "log").open("w") as log:
            subprocess.run(["/usr/bin/time", "-f", "%M", "-o", "peak", *cmd],
                           cwd=cwd, env=env, stdout=log, stderr=log, check=True)
        stream = cwd / "stream.264"
        if corpus.digest(stream) != checked["sha256"]:
            if case.engine != "x264" or checked["threads"] == 1:
                raise ValueError("memory run changed the verified stream")
            data = stream.read_bytes()
            info = study.execution(case, data, (cwd / "log").read_text())
            if info["settings"] != checked.get("settings"):
                raise ValueError("memory run changed x264 settings")
            tracks.check_idrs(data, case.source.frames, case.keyint, periodic=False)
            study.decoded_stream(stream, case.source)
        peak = int((cwd / "peak").read_text())
        if peak <= 0:
            raise ValueError("invalid peak RSS")
        return peak / 1024


def memory(args, machine, locked, groups, anchors):
    """Replay each distinct, verified single-session anchor once. Never replace a timing."""
    if sys.platform != "linux" or "GNU" not in subprocess.check_output(
            ["/usr/bin/time", "--version"], text=True):
        raise ValueError("isolated RSS requires GNU time on Linux")
    binaries = args.memory_bin.resolve()
    build = study.provenance(SimpleNamespace(bin=binaries, rounds=machine["rounds"]),
                             study.process.available_cpus())
    if any(machine.get(k) != v for k, v in build.items()):
        raise ValueError("memory probe needs the same machine, drivers and binaries")
    extra = {}
    for folder in args.runs:
        for path in folder.glob("*.match.json"):
            extra[path.name.removesuffix(".match.json")] = json.loads(path.read_text())["extra"]
    inputs, measured = {}, {}
    for row in anchors:
        if row["streams"] != 1 or "fps" not in row:
            continue
        name, mode, engine, point = key = tuple(row[k] for k in ("clip", "mode", "encoder", "point"))
        if name not in inputs:
            src = locked[name]
            path = selection.checked_path(src, args.root, "video").resolve()
            inputs[name] = study.encode.Input(name, src["pixel_sha256"], path, int(src["frame_count"]),
                                              corpus.rate(src["fps"]), "{width}x{height}".format(**src))
        if key not in measured:
            checked = groups[name, mode, 1][engine].get(point)
            if checked is None:
                checked = extra[name][engine][str(point)]
            case = study.Case(binaries, inputs[name], mode, *engine.split("-", 1), point, 1, machine["cpus"])
            measured[key] = isolated_rss(case, checked)
        row["isolated_rss_mib"] = measured[key]
    if not measured:
        raise ValueError("no verified single-session timing points for memory measurement")


def main(argv, prog):
    p = argparse.ArgumentParser(prog=prog, description=__doc__)
    p.add_argument("runs", type=Path, nargs="+", help="paired study directories from one build and machine")
    p.add_argument("--output", required=True, type=Path, help="new directory for tables")
    p.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    p.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    p.add_argument("--screen", action="store_true", help="require only the single speed point, omit BD-rate")
    p.add_argument("--memory-bin", type=Path, help="also replay single-session anchors with GNU time on Linux")
    p.add_argument("--root", type=Path, default=corpus.cache_root(), help="media cache for --memory-bin")
    args = p.parse_args(argv)
    if args.output.exists():
        raise ValueError("report directory already exists")
    try:
        locked = selection.pinned(args.manifest, "video")
        machine, points, matches, groups = read(args.runs, locked, args.screen)
        comparisons = [] if args.screen else list(curves(args.bd, groups))
        anchors = list(summary(machine, groups, points, comparisons, matches, locked, args.screen))
        if args.memory_bin:
            memory(args, machine, locked, groups, anchors)
    except (KeyError, TypeError) as error:
        raise ValueError(f"invalid study checkpoint: {error}") from error
    args.output.mkdir(parents=True)
    study.save(args.output / "run.json", machine)
    write(args.output / "points.csv", POINTS, points)
    write(args.output / "summary.csv", SUMMARY, anchors)
    if comparisons:
        write(args.output / "curves.csv", CURVES, comparisons)
    if matches:
        write(args.output / "matches.csv", ["target", *POINTS], matches)
    valid = sum(r["status"] == "ok" for r in points)
    matched_count = sum(r["status"] == "ok" for r in matches)
    print(f"{machine['cpu']}, {len(groups)} groups, {valid}/{len(points)} verified points, "
          f"{matched_count}/{len(matches)} quality matches")
