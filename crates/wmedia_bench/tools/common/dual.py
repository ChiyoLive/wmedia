"""Three serial measurements per point. A fast control can never hide a slow candidate."""
from collections import defaultdict
import csv
import math
from pathlib import Path
import re
from statistics import geometric_mean

import process
import records

TARGET = 0.90


def options(parser, native, *, csv_option=True):
    parser.add_argument("--reference", choices=("both", native, "ffmpeg"),
                        help=f"speed or report: both (default), {native} or ffmpeg")
    parser.add_argument("--require-target", action="store_true", help="also fail on any dual speed below 90%%")
    if csv_option:
        parser.add_argument("--csv", type=Path, help="write a new local CSV for this dual speed run")


def validate(args):
    if args.reference and args.action not in ("speed", "report"):
        raise ValueError("--reference only applies to speed and report")
    args.reference = args.reference or ("both" if args.action in ("speed", "report") else "ffmpeg")
    if args.require_target and args.reference != "both":
        raise ValueError("--require-target requires both speed references")
    if args.reference == "both" and args.action == "speed" and args.rounds % 3:
        raise ValueError("dual speed requires complete rotations, use --rounds 3, 6, ...")
    if args.csv and args.action != "quality":
        if args.action != "speed" or args.reference != "both":
            raise ValueError("--csv needs a dual speed run")
        args.csv = args.csv.expanduser()
        if args.csv.exists() or (args.save and args.csv.resolve() == args.results.resolve()):
            raise ValueError("choose a new --csv path separate from the history")


def trials(sides, rounds):
    if len(sides) == 2:
        return records.alternate(sides, rounds)
    if len(sides) != 3 or rounds < 3 or rounds % 3:
        raise ValueError("expected three sides and complete rotations")
    samples = {name: [] for name in sides}
    order = list(sides)
    for _ in range(rounds):
        for name in order:
            samples[name].append(sides[name]())
        order = order[1:] + order[:1]
    return samples


def run_identity(row, native):
    """Settings can vary per point. The three binaries must stay fixed across a sweep."""
    digest = r"[0-9a-f]{64}"
    helper = "/helper=" + digest if native == "libopus" else ""
    prefix, _, identity = row["protocol"].partition("@")
    if (not re.fullmatch(digest + helper + "/build=" + digest, identity)
            or not re.fullmatch(digest, row["binary_sha256"])
            or not re.fullmatch(digest, row["ffmpeg_sha256"])):
        raise ValueError("missing or invalid dual build identity")
    return (tuple(row[k] for k in (*records.HEAD, *records.CONTEXT, "rounds") if k != "protocol"),
            prefix.split("/")[0], identity)


def points(table, rows, native):
    """One run, one candidate, two named controls. Never combine separate historical pairs."""
    result = {}
    if not rows or len({run_identity(r, native) for r in rows}) != 1:
        raise ValueError("expected a single dual run with the same candidate and controls")
    versions = {}
    for row in rows:
        key = tuple(row[k] for k in table.key)
        side = row[table.side]
        if versions.setdefault(side, row["version"]) != row["version"]:
            raise ValueError(f"inconsistent versions for {side}")
        values = result.setdefault(key, {}).setdefault(side, {})
        metric = row["metric"]
        value = float(row["value"])
        if metric in values or not math.isfinite(value) or table.units.get(metric) != row["unit"]:
            raise ValueError(f"duplicate or invalid {metric} for {side}")
        values[metric] = value
        if row["protocol"].split("/")[1:2] != ["both"] or int(row["rounds"]) < 3 or int(row["rounds"]) % 3:
            raise ValueError("invalid dual protocol or incomplete rotations")
        expected = {"ffmpeg": row["ffmpeg"], records.OURS: row["commit"]}.get(side)
        if (row["ffmpeg"] == "unused" or row["ffmpeg_sha256"] == "unused"
                or (expected is not None and row["version"] != expected)
                or (side == native and (not row["version"] or f"/{row['version']}@" not in row["protocol"]))):
            raise ValueError("invalid dual reference identity")
    needed = {table.speed, "cpu", "memory"}
    if table.side == "encoder":
        needed.add("kbps")
    for sides in result.values():
        if (sides.keys() != {records.OURS, native, "ffmpeg"}
                or any(not needed.issubset(m) or m[table.speed] <= 0 for m in sides.values())):
            raise ValueError(f"incomplete comparison: expected wmedia, {native} and FFmpeg at the same point")
    return result


def ratios(table, sides, native):
    return tuple(sides[records.OURS][table.speed] / sides[name][table.speed] for name in (native, "ffmpeg"))


def label(point):
    protocol = point["protocol"].split("/")
    if "threads" in point:
        return f"{point['stream_id']} ({point['threads']} {'thread' if point['threads'] == '1' else 'threads'})"
    if "bitrate" in point:
        return f"{point['input_id']} ({point['bitrate']} bit/s)"
    return f"{point['stream_id']} ({protocol[2]})"


def show(table, results, native):
    unit = "fps" if table.speed == "fps" else "× real time"
    names = (records.OURS, native, "ffmpeg")
    payload = table.side == "encoder"
    cpu = "ms/frame" if table.speed == "fps" else "ms/s"
    print(f"| Input | {unit}, wmedia / {native} / FFmpeg | vs {native} | vs FFmpeg | 90% of both "
          f"| CPU {cpu} | Memory MiB |" + (" Payload kbit/s |" if payload else ""))
    print("|---|---:|---:|---:|---|---:|---:|" + ("---:|" if payload else ""))
    pairs = []
    for key, sides in results.items():
        a, b = ratios(table, sides, native)
        pairs.append((a, b))
        def values(metric, digits=1):
            return " / ".join(f"{sides[name][metric]:.{digits}f}" if metric in sides[name] else "–" for name in names)
        print(f"| {label(table.names(key))} | {values(table.speed)} | {a:.2%} | {b:.2%} "
              f"| {'PASS' if min(a, b) >= TARGET else 'MISS'} | {values('cpu')} | {values('memory')} |"
              + (f" {values('kbps', 2)} |" if payload else ""))
    if table.speed == "fps" and any("delay" in sides[records.OURS] for sides in results.values()):
        print("\n| Input | Delay in packets | Latency p95 / p99 ms | Live p50 / p95 / p99 ms | First frame ms |")
        print("|---|---:|---:|---:|---:|")
        for key, sides in results.items():
            ours = sides[records.OURS]
            def latency(*metrics):
                return " / ".join(f"{ours[k]:.2f}" for k in metrics) if all(k in ours for k in metrics) else "–"
            print(f"| {label(table.names(key))} | {ours.get('delay', '–')} "
                  f"| {latency('latency_p95', 'latency_p99')} | {latency('live_p50', 'live_p95', 'live_p99')} "
                  f"| {latency('first_frame')} |")
    passed = sum(min(pair) >= TARGET for pair in pairs)
    print(f"\n{passed} of {len(pairs)} points reached 90% of both controls. "
          f"Geometric means vs {native} and FFmpeg: "
          + " / ".join(f"{geometric_mean(group):.2%}" for group in zip(*pairs, strict=True)) + ".")
    return passed == len(pairs)


def finish(args, table, rows, native):
    """Publish only complete sweeps. Local evidence can describe dirty builds, unlike --save."""
    result = points(table, rows, native)
    if args.csv:
        with args.csv.open("x", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, table.fields, lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    if args.save:
        table.append(args.results, rows)
    passed = show(table, result, native)
    return passed or not args.require_target


def report(args, table, native, wanted, inputs):
    """Re-evaluate each ratio separately, including regressions against the same reference."""
    machine = args.machine or process.machine()
    grouped = defaultdict(list)
    for row in table.read(args.results):
        if row["machine"] == machine and row.get("protocol", "").split("/")[1:2] == ["both"] and wanted(row):
            grouped[records.record(row)].append(row)
    if not grouped:
        raise ValueError("no matching dual records on this machine")
    *earlier, last = sorted(grouped, key=lambda key: key[2])
    after = points(table, grouped[last], native)
    selected = [table.names(key) for key in after]
    found = {p.get("stream_id", p.get("input_id")) for p in selected}
    if missing := set(inputs or ()) - found:
        raise ValueError(f"incomplete run, missing inputs: {', '.join(sorted(missing))}")
    if "threads" in selected[0]:
        threads = set(map(str, args.threads or [])) or {p["threads"] for p in selected}
        if {(p["stream_id"], p["threads"]) for p in selected} != {(s, t) for s in found for t in threads}:
            raise ValueError("incomplete run, missing requested thread counts")
    before = {key: (run[1], sides) for run in earlier for key, sides in points(table, grouped[run], native).items()}
    print(f"{last[0]}, {last[1]}\n")
    passed = show(table, after, native)
    worse = []
    common = after.keys() & before.keys()
    for key in common:
        commit, old = before[key]
        for name, a, b in zip((native, "ffmpeg"), ratios(table, old, native), ratios(table, after[key], native),
                              strict=True):
            if b < a * records.SLOWER:
                worse.append(f"{label(table.names(key))} vs {name} fell from {a:.2%} at {commit} to {b:.2%}")
    print(f"\n{len(common)} of {len(after)} points have an earlier record. "
          f"{len(worse)} ratios fell by more than {1 - records.SLOWER:.0%}.")
    for line in sorted(worse):
        print(line)
    return not worse and (passed or not args.require_target)
