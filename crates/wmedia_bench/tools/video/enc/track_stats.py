"""Replay verified regression/dev streams for rate and search diagnostics, never timing."""
import argparse
import csv
from pathlib import Path
import re
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import _common  # noqa: F401
import corpus
import ipbench
import report
import tracks

FIELDS = ("index pts kind initial_qp qp retries packet_bytes blocks skips intra coded large "
          "searches rounds improvements refinements intra_q8 small_q8 large_q8 chroma_q8").split()
KEY = "mode clip point side".split()
SUMS = ["retries", *FIELDS[6:]]
SUMMARY = KEY + ["status", "pictures", "mean_qp", "max_qp", "first_over", "peak_debt_bits",
                 "min_credit_bits", "max_packet", *SUMS, "sha256"]


def pictures(log, w, h):
    expected = ((w + 15) // 16) * ((h + 15) // 16)
    for line in log.splitlines():
        if line.startswith("picture,"):
            row = {k: (v if k == "kind" else int(v))
                   for k, v in zip(FIELDS, line.split(",")[1:], strict=True)}
            if (row["blocks"] != expected or row["skips"] + row["intra"] > expected
                    or row["coded"] + row["skips"] > expected
                    or row["refinements"] > row["searches"] or row["improvements"] > row["searches"]
                    or row["qp"] < row["initial_qp"] or row["qp"] > 51
                    or sum(row[k] for k in FIELDS[-4:]) > row["packet_bytes"] * 2048):
                raise ValueError(f"inconsistent counters: {row}")
            yield row


def credits(packets, rate, fps):
    bits = rate
    for i, size in enumerate(packets):
        bits -= size * 8
        yield bits
        # Take differences of exact cumulative production, not rounded frame rates.
        bits = min(rate, bits + int(rate * (i + 1) / fps) - int(rate * i / fps))


def block_modes(log, w, h, n):
    """Decode FFmpeg's fixed-width progressive Baseline I/P diagnostic grid."""
    cols, rows = (w + 15) // 16, (h + 15) // 16
    # Probing the input can decode a prefix. Use only the final decoder's
    # grids and check every row before emitting a count.
    prefix = r"^\[h264 @ [^\]]+\] "
    headers = list(re.finditer(prefix + r"New frame, type: (\w+)$", log, re.M))[-n:]
    if n <= 0 or len(headers) != n or headers[0][1] != "I":
        raise ValueError("missing macroblock maps")
    result = []
    for i, match in enumerate(headers):
        end = headers[i + 1].start() if i + 1 < n else len(log)
        kind = match[1]
        grid = re.findall(prefix + r" *(\d+) ([IiS>].*)$", log[match.end():end], re.M)
        if (kind not in ("I", "P") or [int(y) for y, _ in grid] != list(range(0, 16 * rows, 16))
                or any(len(row) != 3 * cols for _, row in grid)):
            raise ValueError(f"invalid macroblock map at frame {i}")
        modes = "".join(row[::3] for _, row in grid)
        if set(modes) - set("IiS>" if kind == "P" else "Ii"):
            raise ValueError(f"unsupported macroblock type at frame {i}")
        result.append(dict(kind=kind, blocks=len(modes), skips=modes.count("S"),
                           intra=modes.count("I") + modes.count("i")))
    return result


def replay(args, src, key, digest, details):
    source, w, h, fps, n = src
    ours = key["side"] == "wmedia"
    mode, point = key["mode"], key["point"]
    tools, env = tracks.preset(args.preset, mode)
    config = SimpleNamespace(encoder=args.encoder, openh264=args.openh264, test="screen",
                             mode=mode, tools=tools)
    cmd = tracks.command(config, source, h, point, ours, width=w, fps=fps, frames=n)
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        proc = subprocess.run(list(map(str, cmd)), cwd=work, env=env if ours else None,
                              capture_output=True, text=True)
        failed = proc.returncode != 0
        if failed and (digest or not ours or "BufferExceeded" not in proc.stderr):
            raise ValueError(f"{key}: {proc.stderr[-300:]}")
        if not failed and (not digest or corpus.digest(work / "stream.264") != digest):
            raise ValueError(f"unverified stream {key}")
        rows = list(pictures(proc.stderr, w, h)) if ours else []
        packets = [int(r["packet_bytes"]) for r in report.rows(work / "latency.csv")]
        if not failed and (len(packets) != n or sum(packets) != (work / "stream.264").stat().st_size):
            raise ValueError("wrong packet count or size")
        if ours and ([r["packet_bytes"] for r in rows] != packets
                     or [r["index"] for r in rows] != list(range(len(packets)))
                     or sorted(r["pts"] for r in rows) != list(range(len(rows)))):
            raise ValueError("inconsistent or missing statistics")
        balances = list(credits(packets, point, fps))
        first, debt = tracks.budget_debt(packets, point, fps)
        if debt != max(0, -min(balances, default=0)) or (ours and debt):
            raise ValueError("inconsistent credit")
        record = dict(key, status="BufferExceeded" if failed else "ok", pictures=len(packets),
                      first_over=first, peak_debt_bits=debt, min_credit_bits=min(balances, default=None),
                      max_packet=max(packets, default=None), sha256=digest)
        if args.block_modes and not failed:
            log = subprocess.run(["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-xerror",
                                  "-loglevel", "repeat+debug", "-debug", "mb_type", "-threads", "1",
                                  "-i", "stream.264", "-fps_mode", "passthrough", "-f", "null", "-"],
                                 cwd=work, text=True, stderr=subprocess.PIPE, check=True).stderr
            maps = block_modes(log, w, h, n)
            if ours:
                if any(row[k] != value for row, mb in zip(rows, maps, strict=True) for k, value in mb.items()):
                    raise ValueError(f"decoder block counts disagree for {key}")
            else:
                for i, mb in enumerate(maps):
                    details.writerow(dict(key, index=i, packet_bytes=packets[i], credit_bits=balances[i], **mb))
                record.update({k: sum(mb[k] for mb in maps) for k in ("blocks", "skips", "intra")})
        if rows:
            for row, balance in zip(rows, balances, strict=True):
                details.writerow(dict(key, credit_bits=balance, **row))
            record.update({k: sum(r[k] for r in rows) for k in SUMS})
            record["mean_qp"] = round(sum(r["qp"] for r in rows) / len(rows), 3)
            record["max_qp"] = max(r["qp"] for r in rows)
        else:
            record["packet_bytes"] = sum(packets)
        return record


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("output", type=Path)
    parser.add_argument("clips", nargs="+")
    parser.add_argument("--encoder", type=Path, required=True, help="build with residual-stats")
    parser.add_argument("--openh264", type=Path, help="also audit verified OpenH264 rates")
    parser.add_argument("--preset", choices=tracks.PRESETS, default="mac-v1")
    parser.add_argument("--manifest", type=Path, default=corpus.DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--mode", choices=["zero", "live"], action="append")
    parser.add_argument("--half-rate", action="store_true", help="replay the separate ABR stress run")
    parser.add_argument("--block-modes", action="store_true",
                        help="count I/P macroblock types with FFmpeg and cross-check encoded counts")
    args = parser.parse_args()
    if args.block_modes and args.mode != ["zero"]:
        parser.error("--block-modes requires --mode zero")
    table = report.unique(report.rows(args.quality), KEY)
    sources = list(ipbench.inputs(args.manifest, args.root, args.clips))
    with args.output.open("x") as out, args.output.with_suffix(".pictures.csv").open("x") as raw:
        summary = csv.DictWriter(out, SUMMARY, lineterminator="\n")
        summary.writeheader()
        details = csv.DictWriter(raw, KEY + ["credit_bits", *FIELDS], lineterminator="\n")
        details.writeheader()
        for src in sources:
            clip = src[0].stem
            for mode in args.mode or ["zero", "live"]:
                for point in tracks.ladder(mode, src[2], half_rate=args.half_rate):
                    sides = ["wmedia", "reference"] if args.openh264 and mode == "zero" else ["wmedia"]
                    for side in sides:
                        key = dict(mode=mode, clip=clip, point=point, side=side)
                        digest = table.get((mode, clip, str(point), side), {}).get("sha256", "")
                        r = replay(args, src, key, digest, details)
                        summary.writerow(r)
                        out.flush()
                        print(clip, mode, point, side, r["status"], r["pictures"], file=sys.stderr)


if __name__ == "__main__":
    main()
