"""Diagnostic, one-slice I/P comparisons. Never generates acceptance scorecards."""
import argparse
import csv
import math
import os
from pathlib import Path
import re
import subprocess
import tempfile

import _common  # noqa: F401
import corpus
import report
import tracks
from cpu_load import LoadGuard

ENGINES = {"base": ("openh264", "x264", "rusty-fast", "wmedia", "wmedia-v1"),
           "high": ("x264", "rusty-fast", "rusty-balanced", "wmedia")}
QPS = (22, 28, 34, 40)
KEY = ["clip", "profile", "rc", "point", "engine"]
QUALITY = KEY + ["status", "kbps", "psnr", "ssim", "vmaf", "min_qp", "max_qp",
                 "first_over", "peak_debt_bits", "sha256"]
SPEED = KEY + ["trial", "fps", "cpu_s_per_s", "rss_mib", "sha256"]


def inputs(manifest, root, clips):
    locked = corpus.load(manifest.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(corpus.load(manifest), locked)
    locked = corpus.only(locked, "video")
    if not clips or len(set(clips)) != len(clips) or any(
            name not in locked or locked[name]["split"] not in ("regression", "dev")
            for name in clips):
        raise ValueError("select distinct regression or development clips")
    for name in clips:
        row = locked[name]
        path = corpus.clip_path(row, root)
        corpus.pixels(row, path)
        yield (path.resolve(), int(row["width"]), int(row["height"]),
               corpus.rate(row["fps"]), int(row["frame_count"]))


def command(folder, src, profile, rc, point, engine, verify):
    source, width, height, fps, frames = src
    if engine not in ENGINES[profile] or rc not in ("qp", "abr"):
        raise ValueError("unsupported encoder or mode")
    if engine in ("wmedia", "wmedia-v1"):
        return [folder / "wmedia_bench", "enc", "h264", "track", "ip-" + profile, "modes",
                f"qp={point}" if rc == "qp" else point,
                tracks.geometry_arg(width, height, fps), frames, source,
                *(["--verify"] if verify else [])]
    if engine == "openh264":
        return [folder / "ohbench", source, height, point, frames, width,
                fps.numerator, fps.denominator, "ip-" + rc]
    if engine.startswith("rusty-"):
        return [folder / "rusty_control", source, width, height, fps.numerator,
                fps.denominator, frames, profile, engine.removeprefix("rusty-"), rc, point]
    if rc == "abr" and point % 1000:
        raise ValueError("x264 needs integral kbps")
    control = (["--qp", point] if rc == "qp" else
               ["--bitrate", point // 1000, "--vbv-maxrate", point // 1000,
                "--vbv-bufsize", point // 1000])
    return ["x264", "--preset", "veryfast", "--profile", "baseline" if profile == "base" else "high",
            "--threads", 1, "--lookahead-threads", 1, "--sync-lookahead", 0, "--rc-lookahead", 0,
            "--slices", 1, "--ref", 1, "--bframes", 0, "--no-scenecut", "--keyint", 60,
            "--no-mbtree", "--weightp", 0, "--aq-mode", 0, "--ipratio", 1, "--no-psy",
            *control, "--input-csp", "i420", "--fps", fps, "--input-res", f"{width}x{height}",
            "--frames", frames, "--no-progress", "-o", "stream.264", source]


def inspect(log, frames, profile, qp):
    """Check signalled slice QP and coding constraints, not just CLI arguments."""
    def field(name):
        return [int(x) for x in re.findall(rf"\b{name}\s+[01]+ = (-?\d+)", log)]
    sizes = [int(x) for x in re.findall(r"Packet: (\d+) bytes", log)]
    for name, value in (("profile_idc", 66 if profile == "base" else 100),
                        ("entropy_coding_mode_flag", int(profile == "high")),
                        ("max_num_ref_frames", 1), ("weighted_pred_flag", 0)):
        if set(field(name)) != {value}:
            raise ValueError(f"unexpected {name}")
    init = set(field("pic_init_qp_minus26"))
    if len(init) != 1:
        raise ValueError("expected constant PPS initial QP")
    base = 26 + init.pop()
    qps = [base + delta for delta in field("slice_qp_delta")]
    slices = [value % 5 for value in field("slice_type")]
    vcl = [n for n in field("nal_unit_type") if 1 <= n <= 5]
    if (len(sizes) != frames or min(sizes) <= 0 or len(qps) != frames
            or slices != [2 if i % 60 == 0 else 0 for i in range(frames)]
            or vcl != [5 if i % 60 == 0 else 1 for i in range(frames)]
            or field("first_mb_in_slice") != [0] * frames):
        raise ValueError("not one I/P slice per input with periodic IDR")
    if qp is not None and set(qps) != {qp}:
        raise ValueError(f"slice QP differs from requested {qp}")
    return sizes, qps


def measure(folder, src, profile, rc, point, engine, expected=None):
    source, w, h, fps, n = src
    verify = expected is None
    cmd = command(folder, src, profile, rc, point, engine, verify)
    ours = engine in ("wmedia", "wmedia-v1")
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RUSTY_", "WMEDIA_BENCH_"))}
    if engine == "wmedia-v1":
        omit = ["BALANCE_SLICES"] + (["ABR"] if rc == "qp" else [])
        _, tuned = tracks.preset("mac-v1", "zero", omit=omit)
        env.update((k, v) for k, v in tuned.items() if k.startswith("WMEDIA_BENCH_"))
    env["RUSTY_THREADS"] = "1"
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        try:
            costs = tracks.timed(cmd, cwd, n, fps, env=env)
        except subprocess.CalledProcessError:
            if (verify and ours and rc == "abr"
                    and "BufferExceeded" in (cwd / "tool.log").read_text()):
                return dict(status="BufferExceeded")
            raise
        stream = cwd / "stream.264"
        digest = corpus.digest(stream)
        if not verify:
            if not expected or expected != digest:
                raise ValueError("timed stream differs from verified stream")
            return dict(fps=costs[0], cpu_s_per_s=costs[1], rss_mib=costs[2], sha256=digest)
        trace = subprocess.run(["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-xerror",
                                "-i", "stream.264", "-c:v", "copy", "-bsf:v", "trace_headers",
                                "-f", "null", "-"], cwd=cwd, text=True, stderr=subprocess.PIPE, check=True)
        sizes, qps = inspect(trace.stderr, n, profile, point if rc == "qp" else None)
        if sum(sizes) != stream.stat().st_size:
            raise ValueError("incomplete Annex B byte accounting")
        if engine != "x264":
            name = f"latency_{point}.csv" if ours and rc == "qp" else "latency.csv"
            packets = list(report.rows(cwd / name))
            if sizes != [int(r["packet_bytes"]) for r in packets]:
                raise ValueError("encoder packet sizes do not match independently parsed stream")
        psnr, ssim, vmaf = tracks.verify(cwd, source, w, h, fps, ours)
        if not all(map(math.isfinite, (psnr, ssim, vmaf))):
            raise ValueError("non-finite quality")
        first, debt = tracks.budget_debt(sizes, point, fps) if rc == "abr" else (None, None)
        if ours and debt:
            raise ValueError("candidate violated hard budget")
        return dict(status="ok", kbps=float(sum(sizes) * 8 * fps / n / 1000),
                    psnr=psnr, ssim=ssim, vmaf=vmaf, min_qp=min(qps), max_qp=max(qps),
                    first_over=first, peak_debt_bits=debt, sha256=digest)


def run(args):
    folder = args.bin.resolve()
    timed = args.quality is not None
    sources = list(inputs(args.manifest, args.root, args.clips))
    if timed:
        pinned = report.unique(report.rows(args.quality), KEY)
        guard = LoadGuard(args.output.with_suffix(".load.csv"))
    with args.output.open("x") as out:
        csvout = csv.DictWriter(out, SPEED if timed else QUALITY, lineterminator="\n")
        csvout.writeheader()
        for src in sources:
            clip = src[0].stem
            for profile in args.profile or ENGINES:
                engines = ENGINES[profile]
                for rc in args.rc or (("qp",) if timed else ("qp", "abr")):
                    grid = QPS if rc == "qp" else tracks.ladder("zero", src[2])
                    for point in ([grid[2]] if timed else grid):
                        key = dict(clip=clip, profile=profile, rc=rc, point=point)

                        def group():
                            for i, order in enumerate((engines, engines[::-1], engines)):
                                for name in order:
                                    row = dict(key, engine=name)
                                    expected = pinned[tuple(str(row[k]) for k in KEY)]["sha256"]
                                    yield dict(row, trial=i, **measure(folder, src, profile, rc,
                                                                       point, name, expected))

                        if timed:
                            csvout.writerows(guard.run((f"{profile}-{rc}", clip, point), group))
                        else:
                            for engine in engines:
                                data = measure(folder, src, profile, rc, point, engine)
                                csvout.writerow(dict(key, engine=engine, **data))
                        out.flush()
                        print(clip, profile, rc, point, flush=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    parser.add_argument("clips", nargs="+")
    parser.add_argument("--bin", type=Path, required=True, help="directory with three control binaries")
    parser.add_argument("--manifest", type=Path, default=corpus.DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--profile", action="append", choices=ENGINES)
    parser.add_argument("--rc", action="append", choices=("abr", "qp"))
    parser.add_argument("--quality", type=Path, help="time third points instead, checking verified hashes")
    run(parser.parse_args())
