"""Verified full-track rusty_h264 comparisons on locked development inputs only."""
import argparse
import csv
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
from types import SimpleNamespace

import _common  # noqa: F401
import confirm
import cpu_load
import corpus
import report
import scorecard
import tracks

PRESETS = ("fast", "balanced", "quality")
KEY = ("mode", "clip", "point")
EXTRA = ("idr", "b_pictures", "first_over", "peak_debt_bits")
QUALITY = tracks.HEADER + list(EXTRA)


def inspect(log, mode, frames, limit):
    """Account for the actual access units and coding order independently of the API."""
    def field(name):
        return [int(v) for v in re.findall(rf"\b{name}\s+[01]+ = (-?\d+)", log)]

    sizes = [int(x) for x in re.findall(r"Packet: (\d+) bytes", log)]
    pictures = [v % 5 for v in field("slice_type")]
    nals = [v for v in field("nal_unit_type") if 1 <= v <= 5]
    if (len(sizes) != frames or min(sizes) <= 0 or len(pictures) != frames or len(nals) != frames
            or set(field("profile_idc")) != {66 if mode == "zero" else 100}
            or set(field("entropy_coding_mode_flag")) != {int(mode != "zero")}
            or field("first_mb_in_slice") != [0] * frames):
        raise ValueError("unexpected profile, slice count or access unit count")
    idrs = [i for i, v in enumerate(nals) if v == 5]
    if (not idrs or idrs[0] or max(b - a for a, b in zip(idrs, idrs[1:] + [frames])) > limit
            or any(v not in (0, 1, 2) for v in pictures)
            or (mode != "recording" and 1 in pictures)):
        raise ValueError("unexpected picture type or IDR interval")
    return sizes, len(idrs), pictures.count(1)


def control(binary, src, mode, preset, point, *, expected=None, pair=0, workers=None):
    source, w, h, fps, n = src
    rc = "qp" if mode == "recording" else "abr"
    cmd = [binary.resolve(), source.resolve(), w, h, fps.numerator, fps.denominator,
           n, mode, preset, rc, point]
    limit = 60 if workers is None else tracks.keyint(mode, fps)
    if workers is not None:
        cmd.append(limit)
    env = {k: v for k, v in os.environ.items() if not k.startswith(("RUSTY_", "RFF_", "RS_H264_"))}
    env["RUSTY_THREADS"] = str(workers or 4)
    schedule = f"batch-{workers}" if mode == "recording" else "stream-1"
    tag = [f"rusty_h264/{preset}/{schedule}/gop{limit}"] if workers is not None else []
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        costs = tracks.timed(cmd, cwd, n, fps, env=env)
        stream = cwd / "stream.264"
        digest = corpus.digest(stream)
        length = stream.stat().st_size
        row = [mode, source.stem, point, "reference", pair, float(length * 8 * fps / n / 1000), 0]
        if expected is not None:
            if digest != expected:
                raise ValueError("timed rusty_h264 stream differs from verified hash")
            return row + costs + [""] * 7 + tag + [digest]
        trace = subprocess.run(["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-xerror",
                                "-i", "stream.264", "-c:v", "copy", "-bsf:v", "trace_headers",
                                "-f", "null", "-"], cwd=cwd, text=True, stderr=subprocess.PIPE, check=True)
        sizes, idrs, bs = inspect(trace.stderr, mode, n, limit)
        if sum(sizes) != length:
            raise ValueError("incomplete Annex B byte count")
        first = debt = ""
        if rc == "abr":
            if sizes != [int(r["packet_bytes"]) for r in report.rows(cwd / "latency.csv")]:
                raise ValueError("streaming packet lengths differ from bitstream")
            first, debt = tracks.budget_debt(sizes, point, fps)
        quality = tracks.verify(cwd, source.resolve(), w, h, fps, False)
        if not all(map(math.isfinite, quality)):
            raise ValueError("nonfinite decoded metrics")
        return row + [""] * 7 + quality + tag + [digest, idrs, bs, first, debt]


def execution(candidates, sources):
    """Replay the verified worker and slice settings, including four-worker archives."""
    if all("execution" not in row for row in candidates.values()):
        return SimpleNamespace(execution="fixed4", workers=None, slices=4, header=tracks.HEADER)
    rates = {c: s[3] for c, s in sources.items()}
    labels = {tracks.execution_policy(row, rates[row["clip"]]) for row in candidates.values()}
    if len(labels) != 1:
        raise ValueError("mixed candidate execution settings")
    match = re.fullmatch(r"wmedia/(\d+)/(\d+)/(\d+)(?:/(high|baseline))?", labels.pop() or "")
    if not match or not 1 <= int(match[1]) <= 255 or not 1 <= int(match[2]) <= 16:
        raise ValueError("bad candidate execution settings")
    cfg = SimpleNamespace(execution="machine", workers=int(match[1]), slices=int(match[2]),
                          profile=match[4], header=tracks.AUDITED_HEADER)
    tracks.check_execution(cfg, candidates.values(), rates)
    return cfg


def baseline(path, mode, manifest):
    """Keep all actual rates, including any points added to resolve overlap."""
    selected = [r for r in report.rows(path) if r["mode"] == mode and r["side"] == "wmedia"]
    data = report.unique(selected, KEY)
    for (_, clip, point), r in data.items():
        if (clip not in manifest or int(point) <= 0 or r["pair"] != "0" or r["wall_fps"]
                or not re.fullmatch("[0-9a-f]{64}", r["sha256"])
                or not all(math.isfinite(float(r[k])) for k in ("kbps", "psnr", "ssim", "vmaf"))
                or float(r["kbps"]) <= 0):
            raise ValueError(f"invalid baseline for {clip} {point}")
    for clip, meta in manifest.items():
        for pt in tracks.ladder(mode, int(meta["height"])):
            if (mode, clip, str(pt)) not in data:
                raise ValueError(f"missing baseline for {clip} {pt}")
    return {(m, c, int(pt)): r for (m, c, pt), r in data.items()}


def pin(folder, fields, files):
    stamp = folder / "inputs.json"
    digest = [*fields, *(corpus.digest(path) for path in files)]
    if stamp.exists():
        if json.loads(stamp.read_text()) != digest:
            raise ValueError(f"different inputs or binaries in {folder}")
    else:
        folder.mkdir(parents=True, exist_ok=True)
        stamp.write_text(json.dumps(digest))


def verify(args, sources, candidates, keys):
    out = args.directory
    cfg = execution(candidates, sources)
    fields = cfg.header + list(EXTRA)
    verified = {}
    for i, key in enumerate(keys, 1):
        mode, clip, pt = key
        path = out / "points" / f"{clip}-{pt}.csv"
        if not path.exists():
            row = control(args.control, sources[clip], mode, args.preset, pt, workers=cfg.workers)
            confirm.write(path, fields, [row])
            print("quality", i, len(keys), args.preset, *key, flush=True)
        record, = report.rows(path)
        if (tuple(record) != tuple(fields) or (record["mode"], record["clip"], int(record["point"])) != key
                or record["side"] != "reference" or record["pair"] != "0"
                or not re.fullmatch("[0-9a-f]{64}", record["sha256"])
                or not all(math.isfinite(float(record[k])) for k in ("kbps", "psnr", "ssim", "vmaf"))
                or float(record["kbps"]) <= 0):
            raise ValueError(f"invalid checkpoint for {key}")
        verified[key] = record
    confirm.write(out / "control.csv", fields, (r.values() for r in verified.values()))
    confirm.write(out / "quality.csv", cfg.header,
                  ([r[k] for k in cfg.header] for key in keys for r in (verified[key], candidates[key])))
    bd = subprocess.check_output([args.bd, "--full-precision", out / "quality.csv"], text=True)
    (out / "curves.csv").write_text(bd)
    return verified


def time_pairs(args, sources, candidates, keys, verified):
    out = args.directory
    settings = execution(candidates, sources)
    tools, env = tracks.preset(args.candidate, args.mode, profile=getattr(settings, "profile", None))
    config = SimpleNamespace(mode=args.mode, tools=tools, encoder=args.encoder,
                             encoder_env=tracks.execution_env(settings, env), test="confirm",
                             no_bframes=False, flat_b=False, **vars(settings))

    def run(key):
        mode, clip, pt = key
        source, width, height, fps, n = src = sources[clip]
        for idx, ours in enumerate((False, True, True, False, False, True)):
            if ours:
                row = tracks.measure(config, source.resolve(), height, pt, True, idx // 2,
                                     width=width, fps=fps, frames=n)
                if row[-1] != candidates[key]["sha256"]:
                    raise ValueError(f"candidate hash changed at {key}")
            else:
                row = control(args.control, src, mode, args.preset, pt,
                              expected=verified[key]["sha256"], pair=idx // 2, workers=settings.workers)
            yield row

    pin(out / "timed", [args.candidate],
        [args.encoder, tracks.PRESETS[args.candidate], out / "quality.csv", Path(confirm.__file__),
         Path(cpu_load.__file__)])
    timed, logs = confirm.checkpoints(out / "timed", keys, run, args.busy_retries, out / "busy.log",
                                     "timing", settings.header)
    quality = list(report.rows(out / "quality.csv"))
    for row in timed:
        key = row["mode"], row["clip"], int(row["point"])
        if row["side"] == "reference" and row["sha256"] != verified[key]["sha256"]:
            raise ValueError(f"cached hash changed at {key}")
    summary = scorecard.speed_rows(quality, report.rows(out / "curves.csv"), timed, logs)
    if set(summary) != set(keys):
        raise ValueError("incomplete timings")
    confirm.write(out / "pairs.csv", report.GUARDED_HEADER, (r.values() for r in summary.values()))


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("directory", type=Path)
    p.add_argument("baseline", type=Path, help="verified quality.csv from the wmedia track")
    p.add_argument("mode", choices=tracks.MODES)
    p.add_argument("preset", choices=PRESETS)
    p.add_argument("--control", type=Path, required=True)
    p.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    p.add_argument("--clip", action="append", help="compare only these clips, default all development inputs")
    p.add_argument("--root", type=Path, default=corpus.cache_root())
    p.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    p.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    p.add_argument("--candidate", choices=tracks.PRESETS, default="mac-dev3")
    p.add_argument("--time", choices=("screen", "all"))
    p.add_argument("--busy-retries", type=int, default=0)
    args = p.parse_args()
    splits = ("regression", "dev")
    manifest = scorecard.inputs(splits, args.manifest, args.clip)
    if not manifest or args.busy_retries < 0:
        p.error("need development inputs and non-negative retries")
    candidates = baseline(args.baseline, args.mode, manifest)
    files = [args.control, args.baseline, args.bd, args.manifest, args.manifest.with_suffix(".lock.csv"),
             Path(__file__), Path(tracks.__file__), Path(shutil.which("ffmpeg") or "ffmpeg")]
    pin(args.directory / "points", [args.mode, args.preset], files)
    sources = {s[0].stem: s for split in splits if any(r["split"] == split for r in manifest.values())
               for s in tracks.locked_inputs(split, args.root.expanduser(), manifest.keys(), manifest=args.manifest)}
    keys = sorted(candidates, key=lambda k: (k[1], -k[2]))
    verified = verify(args, sources, candidates, keys)
    if args.time:
        if args.time == "screen":
            keys = [(args.mode, c, tracks.ladder(args.mode, sources[c][2])[1 if args.mode == "recording" else 2])
                    for c in sorted(sources)]
        time_pairs(args, sources, candidates, keys, verified)


if __name__ == "__main__":
    main()
