"""Check complete files and measure single-track playback against FFmpeg."""
import argparse
from functools import partial
import hashlib
import json
import math
from pathlib import Path
import struct
import subprocess
import tempfile

import _common  # noqa: F401
import corpus
import cpu_load
import driver
import files
import process
import records

RESULTS = records.BENCH / "research/file/results.csv"
UNITS = dict(speed="x", wall_ms="ms", cpu_ms="ms", peak_mib="MiB", seconds="s",
             probe_bytes="bytes", first_bytes="bytes", reads="count", bytes="bytes", window_max="bytes")
KEY = ("file", "file_sha256", "ordinal", "codec", "window")
RECORDS = records.Records("reader", ("reader", "version", *KEY), KEY, UNITS, speed="speed")
CONTAINERS = dict(Flac="flac", Mp3="mp3", Mp4="mp4", FragmentedMp4="mp4", Wave="wav", Ogg="ogg",
                  Matroska="matroska", Flv="flv", MpegTs="ts")


def invoke(cmd):
    """Keep peak RSS and separate failure diagnostics even for very short probes."""
    with tempfile.TemporaryFile(mode="w+b") as log:
        try:
            wall, cpu, rss = process.timed(cmd, log)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(log.read().decode(errors="replace")[-2048:].strip() or str(error)) from error
        log.seek(0)
        result = process.values(log.read().decode(errors="replace"))
    return result, dict(wall_ms=wall * 1000, cpu_ms=cpu * 1000, peak_mib=rss)


def run(binary, path, *, phase="play", track=None, seek=None, pcm=None, passes=1, window=0, trace=None):
    cmd = [binary, path, "--heap", "--phase", phase, "--window", window, "--passes", passes]
    if track is not None:
        cmd.extend(["--track", track])
    if seek is not None:
        cmd.extend(["--target", seek[0], "--rate", seek[1]])
    if pcm is not None:
        cmd.extend(["--pcm", pcm])
    if trace is not None:
        cmd.extend(["--trace", trace])
    values, metrics = invoke(cmd)
    return values | metrics


def formats(row):
    """Per-channel sample offset, PTS, output rate and channel count for each segment."""
    return [tuple(map(int, row[f"format_{i}"].split(","))) for i in range(int(row["formats"]))]


def offset(layout, position):
    """Bytes before a frame, including all earlier output layouts."""
    return 4 * sum((min(position, b) - a) * c
                   for (a, _, _, c), (b, *_) in zip(layout, layout[1:] + [(position,)])
                   if a < position)


def timestamp(layout, position):
    """Map a cumulative frame count to time in its own segment, including the final endpoint."""
    a, t, rate, _ = next(part for part in reversed(layout) if part[0] <= position)
    return t + position - a, rate


def tail_layout(layout, position, frames):
    if position >= frames:
        return []
    active = max(i for i, (a, *_) in enumerate(layout) if a <= position)
    a, t, rate, channels = layout[active]
    return [(0, t + position - a, rate, channels),
            *((a - position, t, r, c) for a, t, r, c in layout[active + 1:])]


def compare(left, right, start=0, exact=True):
    """Stream a reference suffix and a candidate. Peak and RMS use all differing samples."""
    square = peak = 0.0
    count = 0
    with left.open("rb") as a, right.open("rb") as b:
        a.seek(start)
        while True:
            x, y = a.read(1 << 16), b.read(1 << 16)
            if len(x) != len(y) or len(y) % 4:
                raise ValueError("PCM byte counts disagree")
            if not x:
                break
            if x != y:
                if exact:
                    raise ValueError(f"PCM differs near byte {a.tell() - len(x)}")
                for (s,), (t,) in zip(struct.iter_unpack("<f", x), struct.iter_unpack("<f", y), strict=True):
                    delta = abs(s - t)
                    if not math.isfinite(delta):
                        raise ValueError("non-finite sample")
                    peak = max(peak, delta)
                    square += delta * delta
            count += len(x) // 4
    return dict(peak=peak, rms=math.sqrt(square / max(count, 1)))


def split_replay(path, expected):
    """Both passes in the same process must match the sequential reference byte for byte."""
    size = expected.stat().st_size
    digest = corpus.digest(expected)
    with path.open("rb") as f:
        for _ in range(2):
            left, sha = size, hashlib.sha256()
            while left:
                b = f.read(min(left, 1 << 16))
                if not b:
                    raise ValueError("short replay")
                sha.update(b)
                left -= len(b)
            if sha.hexdigest() != digest:
                raise ValueError("replay changed PCM")
        if f.read(1):
            raise ValueError("extra replay PCM")


def check_track(binary, path, track, reference, folder, *, window=0, evidence=None, label="audio",
                keep=False, positions=()):
    """A sequential run is a local seek oracle only. A lossless lock is independent."""
    full, other = folder / "full.pcm", folder / "replay.pcm"

    def read(phase, name=None, **kw):
        trace = evidence / f"{label}-{name or phase}.csv" if evidence else None
        return run(binary, path, phase=phase, track=track, trace=trace, **kw)

    seq = read("play", pcm=full, window=window)
    frames = int(seq["frames"])
    layout = formats(seq)
    if not frames or int(seq["gaps"]) or not layout or full.stat().st_size != offset(layout, frames):
        raise ValueError(f"invalid PCM timeline ({frames} frames, {seq['gaps']} gaps, {layout})")
    _, first, rate, channels = layout[0]
    if reference:
        if (frames, rate, channels, len(layout)) != (reference["valid_frames"], reference["sample_rate"],
                                                     reference["channels"], 1):
            raise ValueError("lossless output format or frame count differs from lock")
        corpus.digest(full, reference["pcm_sha256"])
    initial = read("first", window=window)
    if int(initial["first_pts"]) != first or int(initial["blocks"]) != 1:
        raise ValueError("first PCM differs from sequential playback")
    replay = read("play", "replay", pcm=other, passes=2, window=max(262144, window))
    split_replay(other, full)
    other.unlink()
    scan = read("scan", window=window)
    at = min(24007, frames // 2)
    target = timestamp(layout, at)
    seek = read("seek-first", window=window, seek=target)
    if int(seek["first_pts"]) != target[0] or int(seek["blocks"]) != 1:
        raise ValueError("first PCM after seek is displaced")
    checks = []
    for q in sorted({0, at, frames // 2 + 1, frames - 1, frames, frames + 1, *positions}):
        other = folder / f"seek-{q}.pcm"
        row = read("seek", f"seek-{q}", seek=timestamp(layout, q), pcm=other, window=window)
        if (int(row["frames"]) != max(0, frames - q) or int(row["gaps"])
                or formats(row) != tail_layout(layout, q, frames)):
            raise ValueError(f"seek {q} returned {row['frames']} frames, {formats(row)} instead of "
                             f"{max(0, frames - q)}, {tail_layout(layout, q, frames)}")
        diff = compare(full, other, offset(layout, min(q, frames)), exact=bool(reference))
        checks.append(dict(target=q, clock_position=timestamp(layout, q), frames=int(row["frames"]), **diff))
        other.unlink()
    if not keep:
        full.unlink()
    return dict(sequence=seq, first=initial, scan=scan, seek_first=seek, seeks=checks, replay=replay,
                independent="locked PCM" if reference else "no lossless oracle")


def audio_tracks(row, probe, codecs):
    if CONTAINERS.get(probe["container"]) != row["container"] or int(probe["audio_tracks"]) != int(row["audio_tracks"]):
        raise ValueError(f"{row['file_id']}: container or audio track count differs from lock")
    audio = [t for t in json.loads(row["tracks_json"]) if t["kind"] == "audio"]
    for i, track in enumerate(audio):
        ident, codec = probe[f"audio_{i}"].split(",")
        expected = track["codec"]
        if codecs and expected not in codecs:
            continue
        if expected != codec and not (codec == "pcm" and expected.startswith("pcm_")):
            raise ValueError(f"{row['file_id']}: expected {expected}, got {codec}")
        if track["track_id"] is not None and int(ident) != track["track_id"]:
            raise ValueError(f"{row['file_id']}: track ID differs from lock")
        yield int(ident), track


def check(args, selected):
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
        if any(args.evidence.iterdir()):
            raise ValueError("choose an empty --evidence directory")
    failed = 0
    with tempfile.TemporaryDirectory() as tmp:
        for name, (row, path) in selected.items():
            trace = args.evidence / f"{name}-probe.csv" if args.evidence else None
            evidence = dict(file=name, file_sha256=row["file_sha256"], tracks={})
            try:
                probe = run(args.bin, path, phase="probe", window=args.window, trace=trace)
                evidence["probe"] = probe
                tracks = list(audio_tracks(row, probe, args.codec))
                if not tracks:
                    print(name, probe["container"], "probe only", probe["probe_bytes"], "bytes")
                for ident, t in tracks:
                    ref = json.loads(row["reference_json"]).get(str(t["ordinal"]))
                    work = Path(tmp) / f"{name}-{ident}"
                    work.mkdir()
                    result = check_track(args.bin, path, ident, ref, work, window=args.window,
                                         evidence=args.evidence, label=f"{name}-{ident}")
                    evidence["tracks"][ident] = result
                    seq = result["sequence"]
                    rms = max(p["rms"] for p in result["seeks"])
                    print(name, ident, t["codec"], seq["frames"], "frames", formats(seq),
                          probe["seek_state"], result["independent"], f"seek_rms={rms:.6g}",
                          f"probe={probe['probe_bytes']} first=+{seq['first_bytes']} "
                          f"scan=+{result['scan']['scan_bytes']} seek=+{result['seek_first']['seek_bytes']} "
                          f"heap={seq['heap_peak']}B rss={seq['peak_mib']:.2f}MiB", flush=True)
            except (ValueError, OSError, KeyError) as error:
                failed += 1
                evidence["failure"] = str(error)
                print(name, "FAILED", error, flush=True)
            if args.evidence:
                (args.evidence / f"{name}.json").write_text(files.compact(evidence) + "\n", encoding="utf-8")
    print(len(selected), "files,", failed, "failures")
    return not failed


def trial(cmd, seconds, ours):
    values, metrics = invoke(cmd)
    if ours:
        if float(values["seconds"]) != seconds:
            raise ValueError("timed playback changed its duration")
        metrics.update(probe_bytes=int(values["probe_bytes"]), first_bytes=int(values["first_bytes"]),
                       reads=int(values["probe_reads"]) + int(values["play_reads"]),
                       bytes=int(values["probe_bytes"]) + int(values["play_bytes"]),
                       window_max=max(int(values["probe_largest"]), int(values["play_largest"])))
    return dict(**metrics, speed=seconds * 1000 / metrics["wall_ms"], seconds=seconds)


def table(rows):
    lines = ["file ordinal reader x wall_ms cpu_ms peak_MiB read_bytes"]
    for key, pair in RECORDS.points(rows).items():
        about = RECORDS.names(key)
        for reader, m in zip(("wmedia", "ffmpeg"), pair, strict=True):
            lines.append(f"{about['file']} {about['ordinal']} {reader} {m['speed']:.3f} "
                         f"{m['wall_ms']:.3f} {m['cpu_ms']:.3f} {m['peak_mib']:.2f} {m.get('bytes', '-')}")
    return "\n".join(lines)


def speed(args, selected):
    version = records.versions(args)
    cpu = cpu_load.host()
    rows = []
    for name, (row, path) in selected.items():
        probe = run(args.bin, path, phase="probe", window=args.window)
        for ident, t in audio_tracks(row, probe, args.codec):
            ordinal = str(t["ordinal"])
            seq = run(args.bin, path, track=ident, window=args.window)
            seconds = float(seq["seconds"])
            if seconds <= 0 or int(seq["gaps"]):
                raise ValueError(f"{name}: empty or discontinuous track")
            ours = [args.bin, path, "--track", ident, "--window", args.window]
            other = ["ffmpeg", "-nostdin", "-xerror", *files.PROBE, "-threads", "1", "-i", path,
                     "-map", f"0:{ordinal}", "-c:a", "pcm_f32le", "-f", "null", "-"]
            sides = dict(wmedia=partial(trial, ours, seconds, True), ffmpeg=partial(trial, other, seconds, False))
            results = cpu_load.alone(cpu, partial(records.alternate, sides, args.rounds))
            for reader, runs in results.items():
                rows.extend(RECORDS.rows(args, version, records.middle(runs), protocol="file/v1/process-audio",
                                         reader=reader, file=name, file_sha256=row["file_sha256"],
                                         ordinal=ordinal, codec=t["codec"], window=str(args.window)))
    if not rows:
        raise ValueError("no matching sound tracks")
    print(table(rows))
    if args.save:
        RECORDS.append(args.results, rows)
    return True


def measure(args):
    if not 0 <= args.window <= 64 << 20:
        raise ValueError("--window must be between 0 and 64 MiB in bytes")
    if args.evidence and args.action != "check":
        raise ValueError("--evidence only applies to check")
    if args.action == "report":
        names = args.input
        if args.split or args.tag or args.provider or args.content_id or args.media or args.container:
            if not args.input and not args.split:
                args.split = files.DEVELOPMENT
            names = files.select(files.pinned(args.manifest), args)
        return RECORDS.report(args.results, args.machine,
                              lambda r: (not names or r["file"] in names)
                              and (not args.codec or r["codec"] in args.codec)
                              and r["window"] == str(args.window),
                              table, lambda r: f"{r['file']} stream {r['ordinal']}")
    if args.action == "speed" and not args.media:
        args.media = "audio"
    chosen = files.select(files.pinned(args.manifest), args)
    selected = {}
    for name, row in chosen.items():
        path = files.file_path(row, args.root).resolve()
        if not path.is_file():
            raise ValueError(f"missing {name}, run tools/common/files.py sync --file {name}")
        selected[name] = row, files.checked(row, path)
    return (check if args.action == "check" else speed)(args, selected)


def main(argv, prog, _):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, whole=True)
    parser.set_defaults(bin=process.binary("examples/file_audio"))
    parser.add_argument("--window", type=int, default=0, help="minimum bytes per range read, zero for exact requests")
    parser.add_argument("--evidence", type=Path, help="directory for per-file check JSON and CSV range traces")
    driver.run(parser, RESULTS, measure, argv)
