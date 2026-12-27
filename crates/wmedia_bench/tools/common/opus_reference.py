"""A separate process times direct libopus calls. Only speed runs need the shared library."""
import math
import os
from pathlib import Path
import subprocess
import tempfile

import corpus
import dual
import process
import records
import references


def options(parser, form, *, decode=False):
    parser.set_defaults(channels=2)
    if form != "opus":
        parser.set_defaults(reference="ffmpeg")
        return
    dual.options(parser, "libopus", csv_option=decode)
    parser.add_argument("--libopus", type=Path, help="trusted shared library file for direct speed trials")
    if decode:
        parser.add_argument("--channels", type=int, choices=(1, 2), default=2,
                            help="output for speed or report (default: 2). check always tests both")


def validate(args):
    if args.format != "opus":
        return
    dual.validate(args)
    if args.libopus and (args.reference != "libopus" or args.action != "speed"):
        raise ValueError("--libopus only applies to direct speed trials")
    if args.channels != 2 and args.reference == "ffmpeg":
        raise ValueError("mono timing requires both references or direct libopus")


def prepare(args):
    """Resolve once and identify the exact reference in the protocol used for history matching."""
    if args.reference == "ffmpeg":
        return records.versions(args)
    helper = args.bin.parent / "examples" / ("opus_reference.exe" if os.name == "nt" else "opus_reference")
    if not helper.is_file():
        raise ValueError(f"missing {helper}. Build wmedia_bench with --example opus_reference")
    both = args.reference == "both"
    if not args.libopus:
        path, build, _ = references.resolve("libopus")
    else:
        path = args.libopus.expanduser().resolve()
        if not path.is_file():
            raise ValueError(f"cannot find libopus at {path}")
    args.control = [helper, path]
    version = records.versions(args, ffmpeg=both)
    version["libopus"] = records.output(*args.control, "version").strip()
    args.identity = f"{version['libopus']}@{corpus.digest(path)}/helper={corpus.digest(helper)}"
    if not args.libopus:
        if version["libopus"] != "libopus " + references.PINS["libopus"].version:
            raise ValueError(f"wrong runtime version: {version['libopus']}")
        args.identity += f"/build={build}"
    return version


def protocol(args, codec, layout, rate, count):
    if args.reference == "ffmpeg":
        # Preserve the existing history, including opus/libopus/... for FFmpeg's wrapper.
        return f"{args.format}/{codec}/{layout}/{rate}/x{count}"
    settings = "/low-delay/20ms/cvbr/complexity=10" if hasattr(args, "encoder") else ""
    mode = "both" if args.reference == "both" else "direct"
    return f"opus/{mode}/{layout}/{rate}/x{count}{settings}/{args.identity}"


def matches(args, row):
    protocol = row.get("protocol", "")
    if protocol.startswith(("opus/direct/", "opus/both/")):
        layout = "mono" if args.channels == 1 else "stereo"
        mode = "both" if protocol.startswith("opus/both/") else "libopus"
        return args.reference == mode and protocol.split("/")[2] == layout
    return args.reference == "ffmpeg"


def direct(rows):
    return rows[0].get("protocol", "").startswith("opus/direct/")


def label(rows):
    if direct(rows):
        version = next(row["version"] for row in rows if row.get("decoder", row.get("encoder")) == "libopus")
        return f"direct {version}"
    return "FFmpeg"


def limit(args):
    name = "direct libopus" if args.reference == "libopus" else "FFmpeg"
    return f"more than {1 - records.SLOWER:.0%} slower relative to {name}"


def metrics(result, seconds, cpu, memory, *, encode):
    samples = round(seconds * 48_000)
    if int(result["samples"]) != samples:
        raise ValueError(f"expected {samples} samples per channel, got {result['samples']}")
    elapsed = float(result["codec_seconds"])
    if not math.isfinite(elapsed) or elapsed <= 0:
        raise ValueError("invalid Opus timing")
    values = {"realtime": seconds / elapsed, "cpu": cpu * 1000 / seconds, "memory": memory}
    if encode:
        if int(result["packets"]) != (samples + 120 + 959) // 960 or int(result["bytes"]) <= 0:
            raise ValueError("wrong Opus packet count or empty output")
        values["kbps"] = int(result["bytes"]) * 8 / seconds / 1000
    return values


def measure(args, seconds, *command):
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        try:
            _, cpu, memory = process.timed([*args.control, *command], log)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(f"libopus failed: {log.read().strip()[-500:]}") from error
        log.seek(0)
        return metrics(process.values(log.read()), seconds, cpu, memory, encode=command[0] == "enc")


def encode(args, path, seconds):
    return measure(args, seconds, "enc", path, args.bitrate[0])


def decode(args, path, count, seconds):
    return measure(args, seconds, "dec", path, args.channels, count)
