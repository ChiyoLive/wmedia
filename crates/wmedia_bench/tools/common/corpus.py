"""Prepare reproducible encoder inputs from public sources."""
import argparse
import csv
import hashlib
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter
from fractions import Fraction
from pathlib import Path

from corpus_analysis import analyze, picture_origin, probe, probe_audio
from corpus_manifest import (ANALYSIS_VERSION, CATEGORIES, DEFAULT, FIELDS, LOCK_FIELDS, MEDIA, QUALITIES,
                             SAMPLE_RATE, SOURCES, SPLITS, check_geometry, filters, has, interval, load,
                             only, rate, samples, source_url)


def cache_root():
    return Path(os.getenv("WMEDIA_CORPUS_DIR") or "~/.cache/wmedia/corpus").expanduser()


def digest(path, expected=""):
    with path.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
    if expected and sha != expected:
        raise ValueError(f"{path}: SHA-256 differs from manifest")
    return sha


def source_path(row, root):
    # One cached download for all windows and transforms of a rendition.
    key = source_url(row) + "#" + row["format_id"]
    return root / "sources" / hashlib.sha256(key.encode()).hexdigest() / "source"


def fetch(row, root):
    out = source_path(row, root)
    if out.exists():
        return digest(out, row.get("source_sha256"))
    out.parent.mkdir(parents=True, exist_ok=True)
    url = source_url(row)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        if row["provider"] == "youtube":
            cmd = ["yt-dlp", "--ignore-config", "--no-playlist", "-f", row["format_id"],
                   "-o", "source", url]
        else:
            cmd = ["curl", "--disable", "--silent", "--show-error", "--fail", "--location",
                   "--proto", "=https", "--output", "source", url]
        subprocess.run(cmd, cwd=tmp, check=True)
        path = Path(tmp) / "source"
        if not path.stat().st_size:
            raise ValueError("empty download")
        sha = digest(path, row.get("source_sha256"))
        path.rename(out)
    return sha


def inspect_frames(row, log):
    first, stop = interval(row)
    fps = rate(row["sample_fps"] or row["fps"])
    info = [line for line in log.splitlines() if "Parsed_showinfo_" in line]
    configs = [m.groups() for line in info if (m := re.search(
        r"config in time_base:\s*([0-9/]+), frame_rate:\s*([0-9/]+)", line))]
    if len(configs) != 1 or rate(configs[0][1]) != fps:
        raise ValueError("unexpected or changing frame rate")
    tick = rate(configs[0][0])
    frames = [line for line in info if " pts:" in line]
    # Container time zero may precede the first picture (e.g. Opus preroll).
    # Anchor native timestamps to frame zero, never to the selected window.
    origin = 0
    if frames and not row["sample_fps"]:
        stamp = re.search(r"\bpts:\s*(-?\d+)\b", frames[0])
        if not stamp:
            raise ValueError("missing first video timestamp")
        origin = int(stamp[1])
        if first:
            frames = frames[1:]
    if tick * fps > 1 or len(frames) != stop - first:
        raise ValueError("invalid time base or truncated clip")
    # A remux can carry millisecond timestamps on a much finer time base.
    tolerance = min(Fraction(1, 1000), 1 / (4 * fps))
    geometry = None
    for index, line in enumerate(frames, first):
        stamp = re.search(r"\bpts:\s*(-?\d+)\b", line)
        size = re.search(r" s:(\d+)x(\d+) ", line)
        if not stamp or not size or " i:P " not in line or " fmt:yuv420p " not in line:
            raise ValueError(f"expected timestamped progressive yuv420p at frame {index}")
        current = tuple(map(int, size.groups()))
        if geometry is None:
            geometry = current
            check_geometry(row, geometry)
        elif current != geometry:
            raise ValueError("changing source dimensions")
        if abs((int(stamp[1]) - origin) * tick - index / fps) > tolerance:
            raise ValueError(f"non-CFR timestamp at display index {index}")


def decode(row, source, output):
    graph = filters(row)
    args = ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-xerror",
            "-protocol_whitelist", "file", "-noautorotate", "-i", source, "-map", "0:v:0",
            "-vf", graph, "-fps_mode", "passthrough", "-pix_fmt", "+yuv420p",
            "-f", "rawvideo", output]
    run = subprocess.run(args, stderr=subprocess.PIPE, text=True, errors="replace")
    if run.returncode:
        raise ValueError(run.stderr[-700:])
    inspect_frames(row, run.stderr)


def pixels(row, path):
    size = int(row["width"]) * int(row["height"]) * 3 // 2
    if path.stat().st_size != int(row["frame_count"]) * size:
        raise ValueError("unexpected yuv420p byte count")
    return digest(path, row.get("pixel_sha256"))


def decode_audio(row, source, output):
    first, stop = samples(row)
    # Integer resampling gives the same samples on every CPU.
    resample = f"aresample={SAMPLE_RATE}:internal_sample_fmt=s32p:out_chlayout=stereo"
    if row["media"] == "both":
        # Sample zero belongs to the first picture. Pad or trim to get there.
        resample += f":async=1:first_pts={round(picture_origin(source) * SAMPLE_RATE)}"
    graph = f"{resample},asetpts=N,atrim=start_sample={first}:end_sample={stop}"
    run = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-xerror",
                          "-protocol_whitelist", "file", "-i", source, "-map", "0:a:0", "-af", graph,
                          "-f", "f32le", output], stderr=subprocess.PIPE, text=True, errors="replace")
    if run.returncode:
        raise ValueError(run.stderr[-700:])


def sound(row, path):
    first, stop = samples(row)
    if path.stat().st_size != (stop - first) * 8:
        raise ValueError("unexpected stereo f32 byte count or truncated clip")
    return digest(path, row.get("audio_sha256"))


def clip_path(row, root):
    return root / "clips" / row["pixel_sha256"] / (row["clip_id"] + ".yuv")


def audio_path(row, root):
    return root / "clips" / row["audio_sha256"] / (row["clip_id"] + ".f32")


def publish(row, root, write, check, field, path):
    """Stage and validate bytes before publishing a content-addressed clip."""
    folder = root / "clips"
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        out = Path(tmp) / "clip"
        write(row, source_path(row, root), out)
        sha = check(row, out)
        dest = path({**row, field: sha}, root)
        dest.parent.mkdir(exist_ok=True)
        out.replace(dest)
    return sha


def prepare(row, root):
    return publish(row, root, decode, pixels, "pixel_sha256", clip_path)


def prepare_audio(row, root):
    return publish(row, root, decode_audio, sound, "audio_sha256", audio_path)


# How to find, check and rebuild each kind of prepared input.
KINDS = {"video": (clip_path, pixels, prepare), "audio": (audio_path, sound, prepare_audio)}


def process(row, root):
    source = source_path(row, root)
    pinned = {**dict.fromkeys(LOCK_FIELDS, ""), **row, "source_sha256": fetch(row, root),
              "analysis_version": ANALYSIS_VERSION}
    if has(row, "video"):
        pinned |= probe(source)
        pinned["pixel_sha256"] = prepare(row, root)
        pinned |= analyze(row, clip_path(pinned, root))
    if has(row, "audio"):
        pinned |= probe_audio(source)
        pinned["audio_sha256"] = prepare_audio(row, root)
    return pinned


def sync(row, root):
    fetch(row, root)
    for kind, (path, check, build) in KINDS.items():
        if has(row, kind):
            dest = path(row, root)
            if dest.exists():
                check(row, dest)
            else:
                build(row, root)
            print("verified", dest)


def verify(row, root):
    digest(source_path(row, root), row["source_sha256"])
    for kind, (path, check, _) in KINDS.items():
        if has(row, kind):
            check(row, path(row, root))
            print("verified", path(row, root))


def check_pair(rows, locked, fields=FIELDS):
    if rows.keys() != locked.keys():
        raise ValueError("manifest and lock contain different rows, run process")
    for name, row in rows.items():
        for key in fields:
            if locked[name][key] != row[key]:
                raise ValueError(f"{name}: changed {key}, run process")


def write_lock(path, rows, pinned):
    # Build beside the destination so replacement is atomic across volumes.
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        candidate = Path(tmp) / path.name
        with candidate.open("w", encoding="utf-8", newline="") as stream:
            writer = csv.DictWriter(stream, LOCK_FIELDS, lineterminator="\n")
            writer.writeheader()
            writer.writerows(pinned[name] for name in rows)
        check_pair(rows, load(candidate, locked=True))
        candidate.replace(path)


def update(path, rows, selected, root):
    pinned = {}
    if len(selected) != len(rows):
        previous = load(path, locked=True)
        rest = {k: v for k, v in rows.items() if k not in selected}
        pinned = {k: v for k, v in previous.items() if k in rest}
        check_pair(rest, pinned)
    for name, row in selected.items():
        print("processing", name, flush=True)
        pinned[name] = process(row, root)
    write_lock(path, rows, pinned)


def report(rows):
    print(f"clips={len(rows)} groups={len({r['group_id'] for r in rows})} "
          f"content_ids={len({r['content_id'] for r in rows})}")
    for key in ("split", "media", "category", "provider", "source_quality"):
        counts = Counter(r[key] for r in rows)
        print(key, " ".join(f"{k}={v}" for k, v in sorted(counts.items())))
    # Keep complexity per clip. Different raster sizes and cadences are not pooled.
    writer = csv.writer(sys.stdout, lineterminator="\n")
    fields = ("clip_id", "content_id", "split", "media", "width", "height", "fps", "frame_count",
              "si_mean", "si_p95", "ti_mean", "ti_p95", "edge_density",
              "duplicate_frame_ratio", "scene_cut_count")
    writer.writerow(fields)
    for row in rows:
        writer.writerow(row[k] for k in fields)


def select(rows, args):
    filters = {key: getattr(args, key) for key in
               ("clip_id", "content_id", "split", "category", "provider", "source_quality")}
    selected = {k: row for k, row in rows.items()
                if all(not values or row[key] in values for key, values in filters.items())
                and (not args.media or has(row, args.media))}
    if not selected:
        raise ValueError("no matching clips")
    if args.clip_id and (missing := set(args.clip_id).difference(selected)):
        raise ValueError(f"unmatched clips: {', '.join(sorted(missing))}")
    return selected


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "process", "sync", "verify", "report"))
    parser.add_argument("csv", nargs="?", type=Path, help="recipe for process, lock for consumers")
    parser.add_argument("--root", type=Path,
                        default=cache_root(),
                        help="cache directory (default: WMEDIA_CORPUS_DIR or ~/.cache/wmedia/corpus)")
    parser.add_argument("--clip", dest="clip_id", action="append")
    parser.add_argument("--content-id", action="append")
    parser.add_argument("--split", action="append", choices=SPLITS)
    parser.add_argument("--media", choices=MEDIA[:2], help="clips for this kind of test, including both")
    parser.add_argument("--category", action="append", choices=CATEGORIES)
    parser.add_argument("--provider", action="append", choices=SOURCES)
    parser.add_argument("--source-quality", action="append", choices=QUALITIES)
    args = parser.parse_args()
    try:
        if args.action in ("process", "sync", "verify"):
            args.root = args.root.expanduser()
        path = args.csv or DEFAULT
        if path.name.endswith(".lock.csv"):
            if args.action == "process":
                raise ValueError("process requires a recipe, not a lock")
            path = path.with_name(path.name.removesuffix(".lock.csv") + ".csv")
        lock = path.with_suffix(".lock.csv")
        rows = load(path)
        if args.action == "process":
            update(lock, rows, select(rows, args), args.root)
            print("wrote", lock)
            return
        pinned = load(lock, locked=True)
        check_pair(rows, pinned)
        selected = select(pinned, args)
        if args.action == "check":
            print(f"{len(rows)} locked clips, {len(selected)} selected")
        elif args.action == "report":
            report(list(selected.values()))
        else:
            action = sync if args.action == "sync" else verify
            for row in selected.values():
                action(row, args.root)
    except (OSError, RuntimeError, ValueError, ZeroDivisionError, csv.Error, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
