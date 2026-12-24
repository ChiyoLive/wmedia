"""Compare reference use and decoded QP at the midpoint of the shared bitrate range."""
import argparse
from bisect import bisect_left
from collections import defaultdict
import csv
import json
import math
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
import ipbench
import quality_delta
import report
import tracks

SIDES = ("reference", "wmedia")
GROUPS = ("intra", "inter_ref", "disposable")
CODES = {f"{q:2}": q for q in range(52)}


def brackets(rows, mode, clip):
    """Use a common log-rate midpoint with a separate bracket for each encoder."""
    series = {s: {} for s in SIDES}
    for (c, p, side), row in rows.items():
        if c == clip:
            series[side][p] = row
    a, b = series.values()
    if len(a) < 2 or a.keys() != b.keys():
        raise ValueError(f"incomplete paired sweep for {clip}")
    rates = {s: sorted((float(row["kbps"]), p) for p, row in t.items()) for s, t in series.items()}
    for pairs in rates.values():
        if len({r for r, p in pairs}) != len(pairs):
            raise ValueError(f"ambiguous rate on {clip}")
    lo = max(p[0][0] for p in rates.values())
    hi = min(p[-1][0] for p in rates.values())
    if lo >= hi:
        raise ValueError(f"no shared rate interval on {clip}")
    rate = math.sqrt(lo * hi)
    for side, pairs in rates.items():
        i = bisect_left(pairs, (rate, -1))
        (low, left), (high, right) = pairs[i - 1:i + 1]
        weight = math.log(rate / low) / math.log(high / low)
        yield (mode, clip, side, rate, left, right, weight)


def roles(stream, frames):
    """ffprobe lists frames in display order. pkt_pos is in bytestream order."""
    positions = sorted((int(f["pkt_pos"]), int(f["pkt_size"])) for f in frames)
    start = 0
    for pos, size in positions:
        if start != pos or size <= 0:
            raise ValueError("gap or overlap between packets")
        start += size
    if start != len(stream):
        raise ValueError("packet sizes do not cover the stream")
    for f in frames:
        pos, size, kind = int(f["pkt_pos"]), int(f["pkt_size"]), f["pict_type"]
        packet = stream[pos:pos + size]
        # NAL headers after Annex B start codes. Emulation prevention keeps
        # those start codes out of the payload of each slice.
        headers = [n[0] for n in packet.split(b"\0\0\1")[1:] if n and (n[0] & 31) in (1, 5)]
        flags = {(h & 31, bool(h & 96)) for h in headers}
        if len(flags) != 1 or kind not in ("I", "P", "B"):
            raise ValueError("missing slice or inconsistent picture role")
        nal, ref = flags.pop()
        if (nal == 5 and kind != "I") or (kind == "I" and not ref):
            raise ValueError("unexpected intra picture")
        yield kind, ref, size


def grids(log, width, height):
    """Decode the CLI's fixed-width two-character macroblock QP entries."""
    cols, rows = (width + 15) // 16, (height + 15) // 16
    # The demuxer's H.264 parser can log a parameter set in the middle
    # of a decoder grid. Only the instance printing frames owns QP rows.
    messages = [s.partition("]") for s in log.splitlines() if s.startswith("[h264 @")]
    instances = {tag for tag, _, msg in messages if "New frame, type:" in msg}
    if len(instances) != 1:
        raise ValueError("expected one decoder with QP grids")
    lines = [msg for tag, _, msg in messages if tag in instances]
    for i, line in enumerate(lines):
        if "New frame, type:" not in line:
            continue
        grid = bytearray()
        for j, row in enumerate(lines[i + 2:i + 2 + rows]):
            if row[:-2 * cols].strip() != str(16 * j):
                raise ValueError("invalid QP grid row")
            try:
                grid.extend(CODES[row[k:k + 2]] for k in range(len(row) - 2 * cols, len(row), 2))
            except KeyError as e:
                raise ValueError("invalid decoded QP") from e
        if len(grid) != cols * rows:
            raise ValueError("truncated QP grid")
        avg = sum(grid) / len(grid)
        yield line.strip()[-1], avg, math.sqrt(max(0, sum(q * q for q in grid) / len(grid) - avg * avg))


def measurements(packets, qp, n):
    groups = defaultdict(list)
    total = 0
    shares = {k: 0 for k in ("ref_p", "ref_b")}
    for (kind, ref, size), (display, avg, sd) in zip(packets, qp, strict=True):
        if kind != display:
            raise ValueError("picture order mismatch")
        group = "intra" if kind == "I" else "inter_ref" if ref else "disposable"
        groups[group].append((size, avg, sd))
        if group == "inter_ref":
            shares["ref_" + kind.lower()] += size
        total += size
    if sum(map(len, groups.values())) != n or total <= 0:
        raise ValueError("missing packets")
    result = {name + "_percent": 100 * count / total for name, count in shares.items()}
    for group in GROUPS:
        items = groups[group]
        result[group + "_pictures"] = len(items)
        result[group + "_percent"] = 100 * sum(b for b, _, _ in items) / total
        for k, suffix in enumerate(("_qp", "_qp_sd"), start=1):
            result[group + suffix] = sum(p[k] for p in items) / len(items) if items else None
    return result


def replay(args, src, row, env):
    path, width, height, fps, n = src
    ours = row["side"] == "wmedia"
    with tempfile.TemporaryDirectory() as temp:
        def run(cmd, variables=None):
            return subprocess.run(list(map(str, cmd)), cwd=temp, env=variables, text=True,
                                  capture_output=True, check=True)

        cmd = tracks.command(args, path, height, int(row["point"]), ours, width=width, fps=fps, frames=n)
        run(cmd, env if ours else None)
        stream = Path(temp) / "stream.264"
        kbps = stream.stat().st_size * 8 * float(fps) / (n * 1000)
        if corpus.digest(stream) != row["sha256"] or abs(kbps - float(row["kbps"])) > 0.00051:
            raise ValueError(f"unverified stream or bitrate on {path.stem} {row['point']} {row['side']}")
        # Get the display order and QP grids from one serial decode. A
        # separate output muxer can interleave its own log with the grid.
        meta = run(["ffprobe", "-v", "repeat+debug", "-threads", "1", "-debug", "qp",
                    "-err_detect", "explode", "-select_streams", "v",
                    "-show_frames", "-show_entries", "frame=pict_type,pkt_pos,pkt_size", "-of",
                    "json", "stream.264"])
        frames = json.loads(meta.stdout)["frames"]
        return measurements(roles(stream.read_bytes(), frames), grids(meta.stderr, width, height), n)


def interpolate(a, b, weight):
    if not 0 <= weight <= 1 or a.keys() != b.keys():
        raise ValueError("invalid interpolation")
    if weight in (0, 1):
        return a if weight == 0 else b
    return {k: (x * (1 - weight) + b[k] * weight if x is not None and b[k] is not None else None)
            for k, x in a.items()}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("clips", nargs="+")
    parser.add_argument("--encoder", type=Path, required=True)
    parser.add_argument("--mode", choices=("live", "recording"), default="recording")
    parser.add_argument("--manifest", type=Path, default=corpus.DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--preset", choices=tracks.PRESETS, required=True)
    parser.add_argument("--set", action="append", default=[], metavar="KEY=VALUE",
                        help="override a candidate preset option, repeat for multiple options")
    args = parser.parse_args()
    args.tools, env = tracks.preset(args.preset, args.mode)
    for option in args.set:
        key, _, value = option.partition("=")
        if not re.fullmatch("[A-Z0-9_]+", key) or not value:
            parser.error(f"invalid preset override {option}")
        env["WMEDIA_BENCH_" + key] = value
    args.no_bframes = args.flat_b = False
    args.test = "screen"
    table = quality_delta.sweep(report.rows(args.quality), args.mode)
    output = []
    for src in ipbench.inputs(args.manifest, args.root, args.clips):
        clip = src[0].stem
        for mode, name, side, rate, left, right, weight in brackets(table, args.mode, clip):
            scores = [replay(args, src, table[clip, p, side], env) for p in (left, right)]
            output.append(dict(mode=mode, clip=name, side=side, kbps=rate, low_rate_point=left,
                               high_rate_point=right, high_weight=weight, **interpolate(*scores, weight)))
            print(clip, side, left, right, file=sys.stderr)
    writer = csv.DictWriter(sys.stdout, fieldnames=list(output[0]), lineterminator="\n")
    writer.writeheader()
    writer.writerows(output)


if __name__ == "__main__":
    main()
