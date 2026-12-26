"""Compare Live packet delay in input frames with the matching x264 CLI, outside timing."""
import argparse
import json
from pathlib import Path
import re
import shutil
import subprocess
import tempfile
from types import SimpleNamespace

import _common  # noqa: F401
import confirm
import corpus
import report
import tracks
import process


HEADER = ("mode,clip,point,frames,x264_threads,wmedia_sha256,reference_sha256,probe_sha256,"
          "wmedia_delay,reference_delay,wmedia_pending,reference_pending").split(",")
# Frame and scene-cut messages can interleave their prefixes on stderr.
# Recognize the frame record even when the prefix went to a different line.
EVENT = re.compile(rb"^(?:x264 \[(?:debug|info|warning)\]: )*"
                   rb"frame= *(\d+) +QP=\S+ +NAL=\d+ +Slice:[IPB]\b", re.MULTILINE)


def peak(pts, submitted):
    """Number of subsequent inputs before a picture's packet, including reorder and drain."""
    n = len(pts)
    if (not n or sorted(pts) != list(range(n)) or len(submitted) != n
            or submitted != sorted(submitted) or submitted[-1] != n):
        raise ValueError("invalid display order or admission counts")
    if any(t >= count or p >= count for t, (p, count) in enumerate(zip(pts, submitted))):
        raise ValueError("packet before input")
    return (max(count - 1 - p for p, count in zip(pts, submitted)),
            max(count - t for t, count in enumerate(submitted)))


def candidate_delay(rows):
    if [int(r["frame"]) for r in rows] != list(range(len(rows))):
        raise ValueError("out-of-order packet index")
    return peak([int(r["pts"]) for r in rows],
                [t + int(r["in_flight"]) for t, r in enumerate(rows)])


def presentation_order(path, frames):
    """Packet positions in display order give the inverse permutation of the coded stream."""
    result = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_frames",
                             "-show_entries", "frame=pkt_pos", "-of", "json", path],
                            capture_output=True, text=True, check=True)
    positions = [int(f["pkt_pos"]) for f in json.loads(result.stdout)["frames"]]
    if result.stderr or len(positions) != frames or len(set(positions)) != frames or min(positions) < 0:
        raise ValueError("incomplete x264 packet mapping")
    return sorted(range(frames), key=positions.__getitem__)


def reference_delay(source, point, threads, expected=None):
    path, width, height, fps, frames = source
    cfg = SimpleNamespace(mode="live", x264_threads=threads, no_bframes=False, flat_b=False,
                          execution="machine" if expected else "fixed4")
    cmd = tracks.command(cfg, "-", height, point, False, width=width, fps=fps, frames=frames)
    cmd[-1:] = ["--verbose", "--demuxer", "raw", "-"]
    size = width * height * 3 // 2
    submitted = []
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        log = cwd / "events.log"
        with path.open("rb") as src, log.open("wb") as writer, log.open("rb") as reader:
            with subprocess.Popen(list(map(str, cmd)), cwd=cwd, stdin=subprocess.PIPE, stderr=writer) as proc:
                partial = b""

                def collect(count):
                    nonlocal partial
                    lines = (partial + reader.read()).split(b"\n")
                    partial = lines.pop()
                    for index in EVENT.findall(b"\n".join(lines)):
                        if int(index) != len(submitted):
                            raise ValueError(f"expected x264 frame {len(submitted)}, got {int(index)}")
                        submitted.append(count)

                for i in range(frames):
                    frame = src.read(size)
                    if len(frame) != size:
                        raise ValueError("truncated input")
                    # A large incomplete raw frame advances the pipe but cannot
                    # be encoded yet. No sleep or wall-clock threshold is used.
                    proc.stdin.write(memoryview(frame)[:-1])
                    proc.stdin.flush()
                    collect(i)
                    proc.stdin.write(frame[-1:])
                proc.stdin.close()
                if proc.wait() or src.read(1):
                    raise ValueError("x264 failed or extra input")
                collect(frames)
        stream = cwd / "stream.264"
        if expected and tracks.x264_tag(stream.read_bytes(), "live", threads, fps) != expected:
            raise ValueError("x264 delay probe differs from the quality settings")
        delay, pending = peak(presentation_order(stream, frames), submitted)
        return delay, pending, corpus.digest(stream)


def cached_reference(cache, source, point, threads, version, expected=None):
    path, w, h, fps, n = source
    key = [version, path.parent.name, path.name, w, h, str(fps), n, point, threads, expected]
    file = cache / f"{path.stem}-{point}.json"
    if file.exists():
        stamp, result = json.loads(file.read_text())
        if key != stamp:
            raise ValueError(f"control changed at {file}")
        delay, pending, digest = result
        if not (0 <= delay < n and 1 <= pending <= n and re.fullmatch("[0-9a-f]{64}", digest)):
            raise ValueError("bad control checkpoint")
        return result
    result = reference_delay(source, point, threads, expected)
    cache.mkdir(parents=True, exist_ok=True)
    temp = file.with_suffix(".tmp")
    temp.write_text(json.dumps([key, result]))
    temp.replace(file)
    return result


def main(argv=None, prog=None):
    p = argparse.ArgumentParser(prog=prog, description=__doc__)
    p.add_argument("directory", type=Path, help="contains the matching quality.csv")
    p.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    p.add_argument("--root", type=Path, default=corpus.cache_root())
    p.add_argument("--split", choices=tracks.selection.DEVELOPMENT, action="append", required=True)
    p.add_argument("--encoder", type=Path, default=process.binary())
    p.add_argument("--preset", choices=tracks.PRESETS, required=True)
    p.add_argument("--reference-cache", type=Path, help="reuse unchanged control probes across presets")
    tracks.add_execution_options(p)
    args = p.parse_args(argv)
    if len(set(args.split)) != len(args.split):
        p.error("provide distinct splits")
    args.mode, args.test, args.no_bframes, args.flat_b = "live", "screen", False, False
    args.tools, env = tracks.preset(args.preset, args.mode)
    try:
        tracks.resolve_execution(args, [args.mode])
        tracks.check_control_version(args, [args.mode])
    except ValueError as exc:
        p.error(str(exc))
    args.encoder_env = tracks.execution_env(args, env)
    quality = report.unique((r for r in report.rows(args.directory / "quality.csv") if r["mode"] == "live"),
                            ("clip", "point", "side"))
    clips = {s[0].stem: s for split in args.split for s in tracks.locked_inputs(
        split, args.root.expanduser(), {c for c, _, _ in quality}, manifest=args.manifest)}
    tracks.check_execution(args, quality.values(), {c: s[3] for c, s in clips.items()})
    keys = sorted({(c, int(pt)) for c, pt, _ in quality})
    if not keys or not {c for c, _ in keys} <= clips.keys():
        p.error("missing Live data or unexpected split")
    probe(args, quality, clips)


def probe(args, quality, clips):
    """Measure complete pairs only, against the exact quality run."""
    cache = args.reference_cache or args.directory / ".delay"
    keys = sorted({(c, int(pt)) for c, pt, _ in quality})
    if not keys or any((c, str(pt), side) not in quality for c, pt in keys for side in ("wmedia", "reference")):
        raise ValueError("missing Live quality pairs")
    version = [corpus.digest(Path(shutil.which("x264") or "x264")), process.available_cpus(),
               corpus.digest(Path(__file__)), corpus.digest(Path(tracks.__file__)),
               corpus.digest(args.manifest.with_suffix(".lock.csv"))]
    results = []
    for idx, (c, pt) in enumerate(keys, 1):
        f, w, h, fps, n = source = clips[c]
        expected = quality[c, str(pt), "reference"].get("execution")
        delay, pending, probe = cached_reference(cache, source, pt, args.x264_threads, version, expected)
        observations = []
        args.packet_observer = lambda rows: observations.append(candidate_delay(rows))
        row = tracks.measure(args, f.resolve(), h, pt, True, 0, width=w, fps=fps, frames=n)
        if row[-1] != quality[c, str(pt), "wmedia"]["sha256"]:
            raise ValueError(f"Live stream changed at {c} {pt}")
        (age, depth), = observations
        results.append(["live", c, pt, n, args.x264_threads, row[-1],
                        quality[c, str(pt), "reference"]["sha256"], probe, age, delay, depth, pending])
        print("delay", idx, len(keys), c, pt, age, delay, flush=True)
    confirm.write(args.directory / "delay.csv", HEADER, results)
