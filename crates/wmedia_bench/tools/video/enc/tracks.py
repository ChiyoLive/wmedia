"""Run independent speed screens or verified RD sweeps. See research/video/enc/protocols/tracks_protocol.md."""
import argparse
import csv
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
import quality_gate
from cpu_load import LoadGuard
from corpus_manifest import DEFAULT, rate
from process import available_cpus
import selection
import process

PRESETS = {name: Path(__file__).resolve().parents[3] / "presets/video/enc/h264" / f"{name}.json"
           for name in ("mac-v1", "mac-lean", "mac-refresh", "mac-spatial", "mac-angles",
                        "mac-live", "mac-recording", "mac-dev2", "mac-dev3", "mac-dev4")}
MODES = ("zero", "live", "recording")
RECORDING_CRF = (22, 27, 32, 37)
CRF_TAIL = (RECORDING_CRF[-1], 42, 47)
HEADER = ("mode,clip,point,side,pair,kbps,filler_kbps,wall_fps,cpu_s_per_s,rss_mib,"
          "encode_fps,p95_ms,p99_ms,late,psnr,ssim,vmaf,sha256").split(",")


AUDITED_HEADER = HEADER[:-1] + ["execution", "sha256"]
LOOKAHEAD = {"zero": 0, "live": 10, "recording": 40}
GOP_SECONDS = {"zero": 2, "live": 2, "recording": 4}
X264_VERSION = "0.165.3222 b35605a"


def keyint(mode, fps):
    """Largest whole-frame spacing that fits the product's time limit."""
    frames = GOP_SECONDS[mode] * fps.numerator // fps.denominator
    if not 1 <= frames < 1 << 32:
        raise ValueError("frame rate cannot represent the keyframe interval")
    return frames


def execution_policy(row, fps):
    """Strip the verified interval so scheduling can be compared across rates."""
    policy, _, spacing = (row.get("execution") or "").rpartition("/")
    if spacing != f"gop{keyint(row['mode'], fps)}":
        raise ValueError(f"missing or mismatched GOP for {row['mode']} {row['side']}")
    return policy


def add_execution_options(parser):
    parser.add_argument("--execution", choices=("machine", "fixed4"), default="machine",
                        help="use time-based GOPs and automatic controls, or replay the fixed 60-frame archive")
    parser.add_argument("--x264-threads", type=thread_count,
                        help="override x264 threading with auto or a positive count")
    parser.add_argument("--x264-version", metavar='"VERSION REVISION"',
                        help=f"require an alternate x264 build for diagnostics (machine defaults to {X264_VERSION})")
    parser.add_argument("--workers", type=int, help="override the candidate Rayon pool size")
    parser.add_argument("--slices", type=int, help="override independent slices per candidate picture")


def add_profile_options(parser):
    parser.add_argument("--profile", choices=("high", "baseline"),
                        help="ZeroLatency profile (default high, baseline with --openh264)")
    parser.add_argument("--openh264", type=Path, help="OpenH264 2.7.0 wrapper for ZeroLatency Baseline")


def resolve_profile(args, modes):
    baseline = getattr(args, "openh264", None) is not None
    profile = getattr(args, "profile", None) or ("baseline" if baseline else "high")
    if "zero" not in modes and (baseline or profile == "baseline"):
        raise ValueError("Baseline and --openh264 apply only to ZeroLatency")
    if baseline and profile != "baseline":
        raise ValueError("ZeroLatency High requires x264, not --openh264")
    if profile == "baseline" and not baseline and getattr(args, "side", None) != "candidate":
        raise ValueError("ZeroLatency Baseline requires --openh264 PATH")
    args.profile = profile


def zero_profile(stream):
    """Read profile_idc and constraint flags from the candidate SPS."""
    match = re.search(rb"\x00\x00\x01[\x07\x27\x47\x67](..)", stream, re.S)
    if match:
        profile, flags = match[1]
        if (profile, flags) == (100, 0x0c):
            return "high"
        if profile == 66 and flags in (0xc0, 0xd0):  # Level 1b sets constraint_set3_flag.
            return "baseline"
    raise ValueError("missing or unexpected ZeroLatency SPS")


def uses_openh264(args, mode):
    return mode == "zero" and getattr(args, "openh264", None) is not None


def check_control_version(args, modes):
    """Fail before encoding if PATH would select a different x264 build."""
    if getattr(args, "side", None) == "candidate" or all(uses_openh264(args, m) for m in modes):
        return
    expected = args.x264_version
    if expected is None:
        if args.execution == "fixed4":
            return
        expected = X264_VERSION
    binary = shutil.which("x264")
    if not binary:
        raise ValueError("the control requires x264 on PATH")
    result = subprocess.run([binary, "--version"], text=True, capture_output=True)
    first = result.stdout.partition("\n")[0].strip()
    if result.returncode or not expected or first != f"x264 {expected}":
        raise ValueError(f"expected x264 {expected}, got {first!r} at {binary}. "
                         "Check PATH or pin the diagnostic build with --x264-version.")
    print(f"{first} at {binary} sha256={corpus.digest(Path(binary))}", file=sys.stderr)


def thread_count(value):
    if value == "auto":
        return value
    if value.isascii() and value.isdecimal() and 1 <= int(value) <= 255:
        return str(int(value))
    raise argparse.ArgumentTypeError("expected auto or a thread count in 1..255")


def resolve_execution(args, modes):
    """Resolve once per invocation. Persist actual counts on resume, including auto defaults."""
    # Archive CSVs lack execution tags. Their ZeroLatency control was always OpenH264.
    if (args.execution == "fixed4" and "zero" in modes and getattr(args, "side", None) != "candidate"
            and not uses_openh264(args, "zero")):
        raise ValueError("ZeroLatency archive replay requires --openh264 PATH")
    resolve_profile(args, modes)
    if args.x264_threads is not None and all(uses_openh264(args, m) for m in modes):
        raise ValueError("cannot set x264 threads for an OpenH264 comparison")
    if args.execution == "fixed4" and any(v is not None for v in (args.x264_threads, args.workers, args.slices)):
        raise ValueError("fixed4 replays the original settings without overrides")
    fixed = args.execution == "fixed4"
    args.x264_threads = args.x264_threads or ("4" if fixed else "auto")
    if args.workers is None:
        args.workers = 4 if fixed else min(255, available_cpus())
    if args.slices is None:
        args.slices = min(args.workers, 16)
    if not 1 <= args.workers <= 255 or not 1 <= args.slices <= 16:
        raise ValueError("expected 1..255 workers and 1..16 slices")


def execution_env(args, env):
    """Only the candidate sees these settings. Keep old binaries usable in fixed4."""
    if args.execution == "fixed4":
        return env
    return {**(os.environ if env is None else env), "WMEDIA_BENCH_WORKERS": str(args.workers),
            "WMEDIA_BENCH_SLICES": str(args.slices)}


def execution_tag(args, ours, stream, log, fps):
    """Read back the actual execution settings for each new quality and speed row."""
    limit = keyint(args.mode, fps)
    if ours:
        match = re.search(r"^track workers=(\d+) slices=(\d+) lookahead=(\d+) keyint=(\d+)$", log, re.M)
        expected = (args.workers, args.slices, LOOKAHEAD[args.mode], limit)
        if not match or tuple(map(int, match.groups())) != expected:
            raise ValueError("candidate worker, slice, lookahead or GOP mismatch")
        policy = f"wmedia/{args.workers}/{args.slices}/{LOOKAHEAD[args.mode]}"
        if args.mode == "zero":
            actual = zero_profile(stream)
            if actual != args.profile:
                raise ValueError(f"expected ZeroLatency {args.profile}, got {actual}")
            policy += f"/{actual}"
        return f"{policy}/gop{limit}"
    if uses_openh264(args, args.mode):
        match = re.search(r"^v2\.7\.0 threads=(\d+) slices=4 keyint=(\d+) ", log, re.M)
        if not match or not 1 <= int(match[1]) <= 4 or int(match[2]) != limit:
            raise ValueError("unexpected OpenH264 configuration")
        return f"openh264/auto/{match[1]}/4/0/gop{limit}"
    check_x264_log(log)
    return x264_tag(stream, args.mode, args.x264_threads, fps, diagnostic=(
        args.no_bframes or args.flat_b or getattr(args, "no_mbtree", False)))


def check_x264_log(log):
    """Check the runtime path as well as the configured CLI options."""
    caps = re.search(r"using cpu capabilities: (.+)", log)
    if not caps or "none!" in caps[1]:
        raise ValueError("missing x264 CPU optimizations")
    if sys.platform == "darwin" and os.uname().machine == "arm64" and "NEON" not in caps[1].split():
        raise ValueError("missing native NEON path for x264 on Apple Silicon")
    if not re.search(r"profile High, level .*4:2:0, 8-bit", log):
        raise ValueError("expected x264 High 8-bit 4:2:0")


def x264_tag(stream, mode, requested, fps, *, diagnostic=False):
    # The CLI includes a printable settings record in a user-data SEI. Its
    # options are stable even when threaded ABR produces different pictures.
    match = re.search(rb"x264 - core [^\x00]+", stream[:8192])
    if not match:
        raise ValueError("missing x264 settings")
    fields = dict(re.findall(r"\b([a-z0-9_]+)=(\S+)", match[0].decode("ascii")))
    actual, workers = int(fields.get("threads", 0)), int(fields.get("lookahead_threads", -1))
    depth = int(fields.get("rc_lookahead", 0))
    limit = keyint(mode, fps)
    if fields.get("keyint") != str(limit):
        raise ValueError("unexpected x264 GOP")
    if actual < 1 or workers < 0 or (requested != "auto" and int(requested) != actual):
        raise ValueError("unexpected x264 thread count")
    # The zerolatency tune replaces frame threads with slices, which one thread does not need.
    policy = ("0", "0", "1" if actual > 1 else "0") if mode == "zero" else ("1", "3", "0")
    if not diagnostic and (depth != LOOKAHEAD[mode] or policy != tuple(
            fields.get(k) for k in ("mbtree", "bframes", "sliced_threads"))):
        raise ValueError("unexpected x264 lookahead, MB-tree, B-frame or threading policy")
    return f"x264/{requested}/{actual}/{workers}/{depth}/{hashlib.sha256(match[0]).hexdigest()}/gop{limit}"


def check_execution(args, rows, rates):
    """Reject mismatched inputs before starting a costly confirmation or delay run."""
    for row in rows:
        mode = row["mode"]
        if row["clip"] not in rates:
            raise ValueError(f"unknown clip {row['clip']}")
        tag = "" if args.execution == "fixed4" else execution_policy(row, rates[row["clip"]])
        if args.execution == "fixed4":
            ok = "execution" not in row
        elif row["side"] == "wmedia":
            expected = f"wmedia/{args.workers}/{args.slices}/{LOOKAHEAD[mode]}"
            if mode == "zero" and getattr(args, "profile", None):
                expected += f"/{args.profile}"
            ok = tag == expected
        elif uses_openh264(args, mode):
            ok = re.fullmatch("openh264/auto/[1-4]/4/0", tag or "")
        else:
            ok = re.fullmatch(rf"x264/{args.x264_threads}/[1-9]\d*/\d+/{LOOKAHEAD[mode]}/[a-f0-9]{{64}}", tag or "")
        if not ok:
            raise ValueError(f"execution settings differ for {mode} {row['side']} (use --execution fixed4 for archives)")


def preset(name, mode, *, profile=None, omit=()):
    """Return the tool string and a fresh environment for the candidate only."""
    if any(k.startswith("WMEDIA_BENCH_") for k in os.environ):
        raise ValueError("unset WMEDIA_BENCH_* before using a frozen preset")
    modes = json.loads(PRESETS[name].read_text())
    if mode == "zero" and profile == "baseline" and "zero_baseline" in modes:
        mode = "zero_baseline"
    if mode not in modes:
        raise ValueError(f"preset {name} does not include {mode}")
    config = modes[mode]
    if mode in ("zero", "zero_baseline") and profile:
        actual = "high" if "rdo" in config["tools"].split("-") else "baseline"
        if actual != profile:
            raise ValueError(f"{name} has no ZeroLatency {profile} preset")
    options = config["options"]
    for key in omit:
        if key not in options:
            raise ValueError(f"no such option in {mode} preset: {key}")
        del options[key]
    return config["tools"], {**os.environ, **{"WMEDIA_BENCH_" + k: v for k, v in options.items()}}


def locked_rows(manifest):
    """Every clip with a picture. Sound is measured by tools/audio/enc."""
    return selection.pinned(manifest, "video")


def locked_inputs(split, root, clips=None, *, manifest=DEFAULT):
    pinned = selection.clips("video", manifest, [split])
    found = False
    for row in pinned.values():
        if row["split"] != split or (clips is not None and row["clip_id"] not in clips):
            continue
        path = selection.checked_path(row, root, "video")
        geometry = parse_format("{width}x{height}@{fps}".format(**row))
        found = True
        yield path, *geometry, int(row["frame_count"])
    if not found:
        raise ValueError(f"no locked inputs for {split}")


def selected_sources(rows, root, manifest):
    """Load the requested clips once, in lock order, even across splits."""
    by_name = {}
    for split in dict.fromkeys(row["split"] for row in rows.values()):
        wanted = {name for name, row in rows.items() if row["split"] == split}
        by_name.update((x[0].stem, x) for x in locked_inputs(split, root.expanduser(), wanted, manifest=manifest))
    if rows.keys() != by_name.keys():
        raise ValueError("selection and locked inputs differ")
    return {name: by_name[name] for name in rows}


def file_inputs(paths, geometry, frames):
    for path in paths:
        if geometry:
            yield path, *geometry, frames
            continue
        match = re.search(r"(720|1080)$", path.stem)
        if not match:
            raise ValueError("expected 720 or 1080 suffix, or --format")
        height = int(match[0])
        yield path, height*16//9, height, 60, frames


def parse_format(value):
    match = re.fullmatch(r"([0-9]+)x([0-9]+)@(.+)", value)
    if not match:
        raise ValueError("expected WIDTHxHEIGHT@FPS or WIDTHxHEIGHT@NUM/DEN")
    width, height = int(match[1]), int(match[2])
    if not (2 <= width <= 4096 and 64 <= height <= 2160 and width % 2 == height % 2 == 0):
        raise ValueError("invalid I420 dimensions")
    fps = rate(match[3])
    # Match Rust's u32 components and H.264 time_scale = 2 * numerator.
    if any(int(part) >= 1 << 32 for part in match[3].split("/")) or fps.numerator >= 1 << 31:
        raise ValueError("frame rate exceeds H.264 timing range")
    return width, height, fps


def geometry_arg(width, height, fps):
    if fps == 60 and (width, height) in ((1280, 720), (1920, 1080)):
        return height
    return f"{width}x{height}@{fps}"


def command(args, source, height, point, ours, *, width, fps, frames):
    machine = getattr(args, "execution", None) == "machine"
    if ours:
        return [args.encoder.resolve(), "enc", "h264", "track", args.mode, args.tools, point,
                geometry_arg(width, height, fps), frames, source,
                *([] if machine else ["--legacy-gop"]), *(["--verify"] if args.test == "quality" else [])]
    if uses_openh264(args, args.mode):
        cmd = [args.openh264.resolve(), source, height, point, frames]
        if machine or geometry_arg(width, height, fps) != height:
            cmd.extend([width, fps.numerator, fps.denominator])
        if machine:
            cmd.append("auto")
        return cmd
    if getattr(args, "ffmpeg_x264", False):
        return ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-xerror",
                "-f", "rawvideo", "-pix_fmt", "yuv420p", "-video_size", f"{width}x{height}",
                "-framerate", fps, "-i", source, "-frames:v", frames, "-an", "-c:v", "libx264",
                "-threads:v", 4, "-preset", "veryfast", "-profile:v", "high", "-g", 60,
                "-b:v", point, "-maxrate", point, "-bufsize", point,
                "-fps_mode", "passthrough", "-f", "h264", "stream.264"]
    rc = (["--preset", "medium", "--crf", point] if args.mode == "recording" else
          ["--preset", "veryfast", "--bitrate", point//1000, "--vbv-maxrate",
           point//1000, "--vbv-bufsize", point//1000])
    extra = ["--tune", "zerolatency"] if args.mode == "zero" else ["--bframes", 0] if args.no_bframes else []
    if args.flat_b:
        extra = ["--ref", 1, "--bframes", 1, "--b-pyramid", "none"]
    if getattr(args, "no_mbtree", False):
        extra.append("--no-mbtree")
    count = getattr(args, "x264_threads", "4")
    threading = [] if count == "auto" else ["--threads", int(count)]
    return ["x264", *rc, *extra, "--profile", "high", *threading, "--keyint", keyint(args.mode, fps) if machine else 60,
            "--input-csp", "i420", "--fps", fps, "--input-res", f"{width}x{height}",
            "--frames", frames, "--no-progress", "-o", "stream.264", source]


def timed(cmd, cwd, frames, fps, *, env=None):
    with (cwd / "tool.log").open("w+") as log:
        print(*cmd, file=sys.stderr)
        try:
            elapsed, cpu, mem = process.timed(cmd, log, cwd=cwd, env=env)
        finally:
            log.seek(0)
            print(log.read(), file=sys.stderr)
    return [frames/elapsed, cpu*fps/frames, mem]


def check_reconstruction(decoded, reconstructed):
    """Compare every byte, including trailing data, with bounded memory."""
    size = 1 << 20
    with decoded.open("rb") as a, reconstructed.open("rb") as b:
        offset = 0
        while True:
            left, right = a.read(size), b.read(size)
            if left != right:
                first = next((i for i, (x, y) in enumerate(zip(left, right)) if x != y),
                             min(len(left), len(right)))
                raise ValueError(f"reconstruction mismatch at byte {offset + first}")
            if not left:
                return
            offset += len(left)


def verify(cwd, source, width, height, fps, ours):
    def ffmpeg(*args):
        return subprocess.run(["ffmpeg", "-nostats", "-hide_banner", "-xerror", *args],
                              cwd=cwd, check=True, stderr=subprocess.PIPE, text=True).stderr
    ffmpeg("-err_detect", "explode", "-i", "stream.264", "-fps_mode", "passthrough",
           "-pix_fmt", "yuv420p", "-f", "rawvideo", "decoded.yuv")
    decoded = cwd / "decoded.yuv"
    if decoded.stat().st_size != source.stat().st_size:
        raise ValueError("decoded frame count")
    if ours:
        check_reconstruction(decoded, cwd / "recon.yuv")
    raw = ["-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", f"{width}x{height}", "-framerate", str(fps), "-i"]
    log = ffmpeg(*raw, decoded, *raw, source, "-filter_complex",
                 "[0:v]split=3[a][b][c];[1:v]split=3[x][y][z];"
                 "[a][x]psnr;[b][y]ssim;[c][z]libvmaf=n_threads=4", "-f", "null", "-")
    return [float(log.rsplit(key, 1)[1].split()[0])
            for key in ("average:", "All:", "VMAF score:")]


def budget_debt(packet_bytes, bitrate, fps):
    """First unaffordable packet and peak debt in bits, in decode order."""
    if bitrate <= 0 or fps <= 0:
        raise ValueError("invalid budget")
    capacity = credit = bitrate
    remainder = debt = 0
    first = None
    for index, size in enumerate(packet_bytes):
        if size <= 0:
            raise ValueError("empty packet")
        credit -= size * 8
        if credit < 0 and first is None:
            first = index
        debt = max(debt, -credit)
        # Preserve debt and carry fractional refills even when the bucket fills.
        refill, remainder = divmod(bitrate * fps.denominator + remainder, fps.numerator)
        credit = min(capacity, credit + refill)
    return first, debt


def check_live_budget(rows, bitrate, fps):
    first, _ = budget_debt((int(row["packet_bytes"]) for row in rows), bitrate, fps)
    if first is not None:
        raise ValueError(f"ABR VBV exceeded at decode index {first}")


def check_idrs(stream, frames, limit, *, periodic):
    """Closed, progressive Annex B streams have one first_mb_in_slice=0 per picture."""
    # The unsigned Exp-Golomb representation of zero starts with a one bit.
    # Ignore continuation slices. IDRs have the same coded and display index.
    pictures = [m[1][0] & 31 for m in re.finditer(rb"\x00\x00\x01(.)[\x80-\xff]", stream, re.S)
                if m[1][0] & 31 in (1, 5)]
    idrs = [i for i, kind in enumerate(pictures) if kind == 5]
    if (len(pictures) != frames or not idrs or idrs[0] != 0
            or any(b - a > limit for a, b in zip(idrs, idrs[1:] + [frames]))
            or (periodic and idrs != list(range(0, frames, limit)))):
        raise ValueError(f"unexpected picture count or IDR spacing for GOP {limit}")
    return idrs


def measure(args, source, height, point, ours, pair, *, width=None, fps=60, frames=120):
    width = width or height*16//9
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        cmd = command(args, source, height, point, ours, width=width, fps=fps, frames=frames)
        env = getattr(args, "encoder_env", None) if ours else None
        resource = timed(cmd, cwd, frames, fps, env=env)
        stream = (cwd / "stream.264").read_bytes()
        tag = []
        if getattr(args, "execution", None) == "machine":
            tag.append(execution_tag(args, ours, stream, (cwd / "tool.log").read_text(), fps))
            if args.test == "quality":
                idrs = check_idrs(stream, frames, keyint(args.mode, fps),
                                  periodic=args.mode == "zero" and (ours or uses_openh264(args, args.mode)))
                print("idr_indices=" + ",".join(map(str, idrs)), file=sys.stderr)
        latency = cwd / "latency.csv"
        times = [""] * 4
        if ours or uses_openh264(args, args.mode):
            with latency.open() as file:
                rows = list(csv.DictReader(file))
            ns = sorted(int(r["encode_ns"]) for r in rows)
            latency_ns = sorted(int(r.get("latency_ns", r["encode_ns"])) for r in rows)
            depth = max(int(r.get("in_flight",1)) for r in rows)
            if depth != min(frames, LOOKAHEAD[args.mode] + 1):
                raise ValueError("wrong queue depth")
            print(f"max_in_flight={depth}", file=sys.stderr)
            if len(ns) != frames or sum(int(r["packet_bytes"]) for r in rows) != len(stream):
                raise ValueError("packet count or length")
            if ours and getattr(args, "packet_observer", None) is not None:
                args.packet_observer(rows)
            if ours and args.mode in ("live", "zero"):
                check_live_budget(rows, point, fps)
            times = [frames*1e9/sum(ns), latency_ns[(frames*95-1)//100]/1e6,
                     latency_ns[(frames*99-1)//100]/1e6,
                     sum(n * fps.numerator > 1_000_000_000 * fps.denominator for n in latency_ns)]
        metrics = [""] * 3
        if args.test == "quality":
            metrics = verify(cwd, source, width, height, fps, ours)
            resource = [""] * 3  # Reconstruction I/O makes process costs asymmetric.
        filler = sum(len(n)+4 for n in stream.split(b"\0\0\0\1")[1:] if n and n[0]&31 == 12)
        label = "x264-ip" if args.no_bframes else ("wmedia" if ours else "reference")
        if args.flat_b:
            label = "x264-flat"
        return [args.mode, source.stem, point, label, pair,
                float(len(stream)*8*fps/(frames*1000)), float(filler*8*fps/(frames*1000)),
                *resource, *times, *metrics, *tag,
                hashlib.sha256(stream).hexdigest()]


def ladder(mode, height, *, half_rate=False):
    if mode == "recording":
        if half_rate:
            raise ValueError("half-rate stress requires an ABR ladder")
        return list(RECORDING_CRF)
    unit = 1_000_000 if height <= 720 else 2_000_000
    if half_rate:
        return [unit // 2]
    return [rate * unit for rate in (1, 2, 4, 8)]


def screen_point(mode, height):
    return ladder(mode, height)[1 if mode == "recording" else 2]


def main(argv=None, prog=None):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("mode", choices=MODES)
    parser.add_argument("test", choices=["screen", "quality", "confirm"])
    parser.add_argument("inputs", type=Path, nargs="*")
    parser.add_argument("--split", choices=selection.DEVELOPMENT, help="use the locked corpus at native rates")
    parser.add_argument("--input", dest="clip", action="append", help="locked development or regression clip, repeat for more")
    parser.add_argument("--manifest", type=Path, help="recipe with a matching .lock.csv for --split")
    parser.add_argument("--root", type=Path, help="prepared corpus cache for --split")
    parser.add_argument("--keep-going", action="store_true",
                        help="record point failures on stderr and exit nonzero after the sweep")
    parser.add_argument("--format", metavar="WIDTHxHEIGHT@FPS", type=parse_format,
                        help="I420 geometry and integer or rational FPS, e.g. 1920x1080@30000/1001")
    parser.add_argument("--frames", type=int, help="consecutive frames per file (default 120)")
    parser.add_argument("--encoder", type=Path, default=process.binary())
    add_profile_options(parser)
    parser.add_argument("--ffmpeg-x264", action="store_true",
                        help="use FFmpeg libx264 veryfast for the Live reference")
    add_execution_options(parser)
    parser.add_argument("--side", choices=["reference", "candidate", "both"], default="both")
    settings = parser.add_mutually_exclusive_group()
    settings.add_argument("--tools")
    settings.add_argument("--preset", choices=PRESETS, help="frozen per-mode tools and tuning")
    diagnostic = parser.add_mutually_exclusive_group()
    diagnostic.add_argument("--extend-from", type=Path, metavar="QUALITY_CSV",
                            help="emit paired extensions for a verified nominal development ladder")
    diagnostic.add_argument("--half-rate", action="store_true",
                            help="stress ABR at half the lowest target, separate from the ladder")
    diagnostic.add_argument("--crf-tail", action="store_true",
                            help="check Recording quality at CRF 37, 42 and 47 separately")
    diagnostic.add_argument("--no-bframes", action="store_true",
                            help="diagnostic x264 quality sweep with --bframes 0")
    diagnostic.add_argument("--flat-b", action="store_true",
                            help="diagnostic x264 sweep with --ref 1 --bframes 1 --b-pyramid none")
    parser.add_argument("--no-mbtree", action="store_true",
                        help="measure x264 without MB-tree on development quality runs")
    parser.add_argument("--load-log", type=Path, help="check background CPU and log attempts")
    parser.add_argument("--point", type=int, help="repeat one confirm group at this bitrate (bps) or CRF")
    args = parser.parse_args(argv)
    if args.clip and not args.split:
        try:
            selected = selection.clips("video", args.manifest or DEFAULT, None, args.clip)
        except ValueError as exc:
            parser.error(str(exc))
        splits = {r["split"] for r in selected.values()}
        if len(splits) != 1:
            parser.error("run each diagnostic sweep on one split at a time")
        args.split, = splits
    if args.clip and len(set(args.clip)) != len(args.clip):
        parser.error("duplicate --input")
    if args.ffmpeg_x264 and (args.mode != "live" or args.no_bframes or args.flat_b or args.execution == "machine" or args.no_mbtree):
        parser.error("--ffmpeg-x264 requires Live with --execution fixed4 and no B-frame or MB-tree diagnostics")
    if args.extend_from and (args.test != "quality" or args.split not in ("regression", "dev")
                             or args.side != "both" or args.keep_going or args.execution != "machine"):
        parser.error("--extend-from requires paired machine quality on a dev or regression split")
    if args.no_mbtree and (args.mode == "zero" or args.side != "reference" or args.test != "quality"
                           or args.split in ("validation", "test") or args.no_bframes or args.flat_b):
        parser.error("--no-mbtree requires Live or Recording development quality with "
                     "--side reference and unchanged B settings")
    if args.half_rate and (args.test != "quality" or args.mode == "recording"
                           or args.split in ("validation", "test")):
        parser.error("--half-rate requires a Zero or Live development quality run")
    if args.crf_tail and (args.test != "quality" or args.mode != "recording"
                          or args.side != "candidate" or args.split in ("validation", "test")):
        parser.error("--crf-tail requires Recording development quality with --side candidate")
    try:
        resolve_execution(args, [args.mode])
        if (args.mode == "zero" or args.execution == "machine") and not args.tools and not args.preset:
            args.preset = "mac-dev4"
        if args.preset:
            args.tools, args.encoder_env = preset(args.preset, args.mode, profile=args.profile)
        elif not args.tools:
            args.tools = "aq"
        args.encoder_env = execution_env(args, getattr(args, "encoder_env", None))
    except ValueError as exc:
        parser.error(str(exc))
    if args.point is not None and (args.test != "confirm" or len(args.inputs) != 1
                                   or args.side != "both" or args.keep_going):
        parser.error("--point requires confirm with one file, both sides and no --keep-going")
    if args.load_log and (args.test == "quality" or args.keep_going):
        parser.error("--load-log requires timing groups without --keep-going")
    if args.clip:
        try:
            selection.clips("video", args.manifest or DEFAULT, [args.split], args.clip)
        except ValueError as exc:
            parser.error(str(exc))
    if args.split:
        if args.inputs or args.format or args.frames is not None:
            parser.error("--split excludes files, --format and --frames")
        inputs = locked_inputs(args.split, (args.root or corpus.cache_root()).expanduser(),
                               set(args.clip) if args.clip else None,
                               manifest=args.manifest or DEFAULT)
    else:
        if not args.inputs or args.root or args.manifest:
            parser.error("provide input files or use --split with optional --root and --manifest")
        inputs = file_inputs(args.inputs, args.format, 120 if args.frames is None else args.frames)
    if args.no_bframes or args.flat_b:
        if args.mode == "zero" or args.side != "reference" or args.test != "quality":
            parser.error("x264 diagnostics require Live or Recording quality --side reference")
    try:
        check_control_version(args, [args.mode])
    except ValueError as exc:
        parser.error(str(exc))
    guard = LoadGuard(args.load_log) if args.load_log else None
    if args.extend_from:
        with args.extend_from.open(newline="") as file:
            original = list(csv.DictReader(file))
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(AUDITED_HEADER if args.execution == "machine" else HEADER)
    failures = 0
    for path, width, height, fps, frames in inputs:
        if frames < 41:
            parser.error("the track protocol uses clips of at least 41 frames")
        if path.stat().st_size != width*height*3//2*frames:
            raise ValueError(f"{path} must be {frames} I420 frames")
        grid = CRF_TAIL if args.crf_tail else ladder(args.mode, height, half_rate=args.half_rate)
        if args.extend_from:
            rows = [r for r in original if r["mode"] == args.mode and r["clip"] == path.stem]
            if any(r["side"] not in ("reference", "wmedia") or r["pair"] != "0" or r["wall_fps"]
                   or len(r["sha256"]) != 64 for r in rows):
                raise ValueError(f"expected verified quality measurements for {path.stem}")
            check_execution(args, rows, {path.stem: fps})
            sides = {s: [r for r in rows if r["side"] == s] for s in ("reference", "wmedia")}
            extra = quality_gate.extension(args.mode, grid, sides)
            if extra is None:
                continue
            grid = [extra]
        if args.point is not None:
            if args.point not in grid:
                parser.error(f"--point must be one of {grid}")
            grid = [args.point]
        elif args.test == "screen":
            grid = [screen_point(args.mode, height)]
        for point in grid:
            def measurements():
                nonlocal failures
                for pair in range(1 if args.test == "quality" else 3):
                    for ours in ([True, False] if pair == 1 else [False, True]):
                        if args.side == ("reference" if ours else "candidate"):
                            continue
                        try:
                            row = measure(args, path.resolve(), height, point, ours, pair,
                                          width=width, fps=fps, frames=frames)
                        except (subprocess.CalledProcessError, ValueError) as exc:
                            if not args.keep_going:
                                raise
                            failures += 1
                            print("FAILED_POINT", args.mode, path.stem, point,
                                  "wmedia" if ours else "reference", pair, exc, file=sys.stderr)
                            continue
                        yield row

            key = (args.mode, path.stem, point)
            rows = guard.run(key, measurements) if guard else measurements()
            for row in rows:
                writer.writerow(round(x, 6) if isinstance(x, float) else x for x in row)
                sys.stdout.flush()
    if failures:
        raise SystemExit(f"{failures} measurements failed")
