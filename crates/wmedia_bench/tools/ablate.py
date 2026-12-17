"""Screen mac-v1 option removals on regression and development clips only. No timing."""
import argparse
import csv
import hashlib
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
from types import SimpleNamespace

import report
import scorecard
import tracks


# Single omissions come directly from the preset. Each joint removal below
# shares at least one decision or set of inputs across the omitted options.
JOINT = {
    "zero": {
        "quiet_tiers": "QUIET FAST_SEARCH_QP",
        "split_tiers": "PARTITION_PROBE FAST_SEARCH_QP",
        "search_policy": "QUIET FAST_SEARCH_QP PARTITION_PROBE SEARCH",
        "prices": "P_VECTOR_RATE INTER_PRICES",
        "coarse_skip": "COARSE MOVING_SKIP",
    },
    "live": {
        "pair_cost": "PAIRED_RMS LIVE_MIDPOINT",
        "pair_search": "PAIRED_RMS PAIRED_SEARCH_QP",
        "pair_all": "PAIRED_RMS LIVE_MIDPOINT PAIRED_SEARCH_QP",
        "motion_run": "MOTION_FLOOR LIVE_MOTION_RUN",
        "pair_gate": "MOTION_FLOOR LIVE_MOTION_RUN B_PAIR_QP",
        "scene_start": "LIVE_STARTUP LIVE_TRANSITIONS",
        "still": "REPEAT_FEEDBACK LIVE_STILL_MISSES",
        "scene_all": "LIVE_STARTUP LIVE_TRANSITIONS REPEAT_FEEDBACK LIVE_STILL_MISSES SCROLL INTRA_PROBE",
        "direct_split": "B_TEMPORAL B_PARTITION",
        "skip_motion": "ZERO_MVD_QP SKIP_RDO",
        "intra": "INTRA_PROBE INTRA_SATD",
    },
}
FIELDS = "mode,variant,clip,point,status,kbps,psnr,ssim,vmaf,sha256".split(",")
MEASURES = ("psnr", "ssim", "vmaf")


def variants(mode):
    options = json.loads(tracks.PRESETS["mac-v1"].read_text())[mode]["options"]
    groups = {k: [k] for k in options}
    groups.update({name: keys.split() for name, keys in JOINT[mode].items()})
    groups["bare"] = list(options)
    return groups


def decode(cwd, source, w, h, fps, frames):
    # Compare decoded pictures in display order without writing two raw YUVs
    # per screen. Use frame indices in a common time base on both inputs.
    timeline = f"settb=1/{fps.numerator},setpts=N*{fps.denominator}"
    graph = (f"[0:v]{timeline},split=4[a][b][c][count];"
             f"[1:v]{timeline},split=3[x][y][z];"
             "[a][x]psnr,nullsink;[b][y]ssim,nullsink;[c][z]libvmaf=n_threads=4,nullsink")
    run = subprocess.run(["ffmpeg", "-nostats", "-hide_banner", "-xerror", "-progress", "pipe:1",
                          "-err_detect", "explode", "-i", "stream.264", "-f", "rawvideo",
                          "-pix_fmt", "yuv420p", "-s", f"{w}x{h}", "-framerate", str(fps), "-i", source,
                          "-filter_complex", graph, "-map", "[count]", "-fps_mode", "passthrough", "-f", "null", "-"],
                         cwd=cwd, text=True, capture_output=True, check=True)
    count = int(run.stdout.rsplit("frame=", 1)[1].splitlines()[0])
    if count != frames:
        raise ValueError(f"decoded {count}, expected {frames}")
    return [float(run.stderr.rsplit(key, 1)[1].split()[0])
            for key in ("average:", "All:", "VMAF score:")]


def probe(args, src, point, cache):
    path, w, h, fps, frames = src
    path = path.resolve()
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        cmd = tracks.command(args, path, h, point, True, width=w, fps=fps, frames=frames)
        process = subprocess.run(list(map(str, cmd)), cwd=cwd, env=args.encoder_env,
                                 capture_output=True, text=True)
        if process.returncode:
            for error in ("BufferExceeded", "Error: Range"):
                if error in process.stderr:
                    return [error.removeprefix("Error: "), "", "", "", "", ""]
            raise RuntimeError(process.stderr)
        stream = (cwd / "stream.264").read_bytes()
        rows = list(report.rows(cwd / "latency.csv"))
        if len(rows) != frames or sum(int(r["packet_bytes"]) for r in rows) != len(stream):
            raise ValueError("packet count or length")
        if max(int(r.get("in_flight", 1)) for r in rows) != {"zero": 1, "live": 11}[args.mode]:
            raise ValueError("wrong queue depth")
        tracks.check_live_budget(rows, point, fps)
        kbps = round(float(len(stream)*8*fps/(frames*1000)), 6)
        digest = hashlib.sha256(stream).hexdigest()
        key = path.stem, digest
        status = "reused"
        if key not in cache:
            cache[key] = decode(cwd, path, w, h, fps, frames)
            status = "decoded"
        return [status, kbps, *cache[key], digest]


def config(mode, binary, omit):
    tools, env = tracks.preset("mac-v1", mode, omit=omit)
    return SimpleNamespace(encoder=binary, mode=mode, tools=tools, encoder_env=env, test="probe",
                           no_bframes=False, flat_b=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path, help="verified mac-v1 regression and dev table")
    parser.add_argument("output", type=Path, help="fresh directory, or resume the same experiment")
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    parser.add_argument("--mode", choices=JOINT, action="append")
    args = parser.parse_args()
    splits = ("regression", "dev")
    meta = scorecard.inputs(splits)
    cache = {}
    points = {}
    for r in report.rows(args.quality):
        if r["clip"] not in meta or r["mode"] not in JOINT:
            parser.error("expected regression and dev only")
        key = r["mode"], r["clip"]
        points.setdefault(key, set()).add(int(r["point"]))
        if r["side"] == "wmedia":
            cache[r["clip"], r["sha256"]] = [r[m] for m in MEASURES]
    sources = [s for split in splits for s in tracks.locked_inputs(split, tracks.corpus.cache_root())]
    args.output.mkdir(exist_ok=True)
    stamp = args.output / "inputs.json"
    digest = [tracks.corpus.digest(p) for p in (args.encoder, args.quality, tracks.PRESETS["mac-v1"],
                                               tracks.DEFAULT.with_suffix(".lock.csv"), Path(__file__),
                                               Path(tracks.__file__), Path(shutil.which("ffmpeg") or "ffmpeg"))]
    if stamp.exists() and json.loads(stamp.read_text()) != digest:
        raise ValueError("different sweep inputs")
    stamp.write_text(json.dumps(digest))
    for mode in args.mode or JOINT:
        for name, omit in variants(mode).items():
            cfg = config(mode, args.encoder, omit)
            path = args.output / f"{mode}-{name}.csv"
            if path.exists():
                for r in report.rows(path):
                    if r["sha256"]:
                        cache[r["clip"], r["sha256"]] = [r[m] for m in MEASURES]
                continue
            tmp = path.with_suffix(".tmp")
            with tmp.open("w") as file:
                out = csv.writer(file, lineterminator="\n")
                out.writerow(FIELDS)
                for src in sources:
                    clip = src[0].stem
                    ladder = set(tracks.ladder(mode, src[2])) | points.get((mode, clip), set())
                    for point in sorted(ladder):
                        result = probe(cfg, src, point, cache)
                        out.writerow([mode, name, clip, point, *result])
                    file.flush()
            tmp.replace(path)
            print(mode, name, "streams in cache", len(cache), flush=True)


if __name__ == "__main__":
    main()
