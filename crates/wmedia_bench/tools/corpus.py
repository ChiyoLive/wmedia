"""Manage H.264 benchmark inputs. Network access is explicit and per clip."""
import argparse
import csv
import hashlib
import json
import math
import re
import shutil
import subprocess
import tempfile
from collections import Counter
from fractions import Fraction
from pathlib import Path

DEFAULT = Path(__file__).resolve().parents[1] / "datasets/v1.csv"
FIELDS = ("clip_id split group_id category provider source_id start_time_ms end_time_ms "
          "width height fps format_id i420_sha256").split()
SPLITS = ("regression", "dev", "validation", "test")
NAME = r"[a-z0-9][a-z0-9_-]*"
SOURCES = {
    "local": NAME, "i420": NAME, "youtube": r"[A-Za-z0-9_-]{11}",
    "aom": r"(?:a2_2k|b1_syn|b2_scc)/[A-Za-z0-9_-]+\.y4m",
}
AOM = "https://media.xiph.org/video/aomctc/test_set/"


def interval(row):
    """CFR display indices whose frame starts lie in [start_ms, end_ms)."""
    fps = Fraction(row["fps"])
    start, end = (int(row[k]) for k in ("start_time_ms", "end_time_ms"))
    if not 0 <= start < end or fps <= 0:
        raise ValueError("invalid time range or frame rate")
    first, stop = (math.ceil(ms * fps / 1000) for ms in (start, end))
    if stop - first < 41:
        raise ValueError("tracks.py requires at least 41 frames")
    return first, stop


def load(path):
    clips, groups, sources, pixels = {}, {}, {}, {}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, strict=True)
        if reader.fieldnames != FIELDS:
            raise ValueError("unexpected CSV header")
        for row in reader:
            try:
                if None in row or None in row.values():
                    raise ValueError("wrong column count")
                name, group, split = row["clip_id"], row["group_id"], row["split"]
                provider, source = row["provider"], row["source_id"]
                if name in clips or split not in SPLITS:
                    raise ValueError("duplicate clip or unknown split")
                if not all(re.fullmatch(NAME, v) for v in (name, group, row["category"])):
                    raise ValueError("invalid clip, group or category")
                if provider not in SOURCES or not re.fullmatch(SOURCES[provider], source):
                    raise ValueError("invalid provider or source")
                if row["format_id"] and (provider != "youtube" or
                                         not re.fullmatch(r"[0-9]+", row["format_id"])):
                    raise ValueError("expected a single numeric YouTube format ID")
                if any(int(row[k]) < 2 or int(row[k]) % 2 for k in ("width", "height")):
                    raise ValueError("I420 requires positive even dimensions")
                first, _ = interval(row)
                sha = row["i420_sha256"]
                if sha and not re.fullmatch(r"[0-9a-f]{64}", sha):
                    raise ValueError("invalid I420 digest")
                if provider == "i420" and (first or not sha):
                    raise ValueError("legacy I420 needs a full file with a pinned digest")
                if groups.setdefault(group, split) != split:
                    raise ValueError(f"group {group} crosses splits")
                if sources.setdefault((provider, source), group) != group:
                    raise ValueError(f"source {source} crosses groups")
                if sha and pixels.setdefault(sha, group) != group:
                    raise ValueError("identical pixels in different groups")
                clips[name] = row
            except (ValueError, ZeroDivisionError) as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not clips:
        raise ValueError("empty manifest")
    return clips


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def fetch(row, root, format_id):
    """Fetch an explicitly selected, authorized source without conversion."""
    provider, source = row["provider"], row["source_id"]
    dest = root / "sources" / row["clip_id"]
    if dest.exists():
        raise ValueError(f"already cached at {dest}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        out = Path(tmp) / "source"
        if provider == "aom" and not format_id:
            subprocess.run(["curl", "--disable", "--fail", "--location", "--proto", "=https",
                            "--output", out, AOM + source], check=True)
        elif provider == "youtube":
            fmt = row["format_id"] or format_id or ""
            if not re.fullmatch(r"[0-9]+", fmt) or (format_id and fmt != format_id):
                raise ValueError("supply a single matching --format-id or use a local file")
            subprocess.run(["yt-dlp", "--ignore-config", "--no-playlist", "--no-simulate",
                            "-f", fmt, "-o", "source", "https://www.youtube.com/watch?v=" + source],
                           cwd=tmp, check=True)
            (Path(tmp) / "format_id").write_text(fmt)
        else:
            raise ValueError("expected an AOM or YouTube source")
        if not out.stat().st_size:
            raise ValueError("empty download")
        Path(tmp).rename(dest)
    print(dest / "source")


def decode(row, source, output):
    first, stop = interval(row)
    width, height = int(row["width"]), int(row["height"])
    fps = Fraction(row["fps"])
    metadata = {"first_frame": first, "frames": stop - first}
    if row["provider"] == "i420":
        shutil.copyfile(source, output)
        return metadata
    # Inspect display timestamps from the same decode as the measured bytes.
    # Trim by frame number to avoid keyframe-dependent seeks and section remuxes.
    args = ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-xerror",
            "-protocol_whitelist", "file", "-noautorotate", "-i", source, "-map", "0:v:0",
            "-vf", f"trim=start_frame={first}:end_frame={stop},showinfo=checksum=0",
            "-fps_mode", "passthrough", "-pix_fmt", "+yuv420p", "-f", "rawvideo", output]
    run = subprocess.run(args, stderr=subprocess.PIPE, text=True, errors="replace")
    if run.returncode:
        raise ValueError(run.stderr[-700:])
    info = [line for line in run.stderr.splitlines() if "Parsed_showinfo_" in line]
    configs = [m.groups() for line in info if (m := re.search(
        r"config in time_base:\s*([0-9/]+), frame_rate:\s*([0-9/]+)", line))]
    if len(configs) != 1 or Fraction(configs[0][1]) != fps:
        raise ValueError("unexpected or changing frame rate")
    tick = Fraction(configs[0][0])
    frames = [line for line in info if " pts:" in line]
    if tick <= 0 or tick * fps > 1 or len(frames) != stop - first:
        raise ValueError("invalid time base or truncated clip")
    # A remux can carry millisecond timestamps on a much finer time base.
    # Check absolute phase, not just the difference between adjacent frames.
    tolerance = min(Fraction(1, 1000), 1 / (4 * fps))
    max_error = Fraction(0)
    for index, line in enumerate(frames, first):
        stamp = re.search(r"\bpts:\s*(-?\d+)\b", line)
        if not stamp:
            raise ValueError(f"missing timestamp at display index {index}")
        max_error = max(max_error, abs(int(stamp[1]) * tick - index / fps))
        if max_error > tolerance:
            raise ValueError(f"non-CFR timestamp at display index {index}")
        if f" s:{width}x{height} " not in line or " i:P " not in line or " fmt:yuv420p " not in line:
            raise ValueError(f"expected progressive {width}x{height} yuv420p at frame {index}")
    metadata.update(time_base=str(tick), max_pts_error_seconds=str(max_error), ffmpeg=subprocess.check_output(
        ["ffmpeg", "-version"], text=True).splitlines()[0],
        color=sorted({line.split("] ", 1)[-1] for line in info if "color_range:" in line}))
    return metadata


def pixels(row, path):
    first, stop = interval(row)
    size = int(row["width"]) * int(row["height"]) * 3 // 2
    if path.stat().st_size != (stop - first) * size:
        raise ValueError("unexpected I420 byte count")
    sha = digest(path)
    if row["i420_sha256"] and sha != row["i420_sha256"]:
        raise ValueError("I420 digest differs from manifest")
    return sha


def prepare(row, root, source):
    name = row["clip_id"]
    dest = root / "clips" / name
    if dest.exists():
        raise ValueError(f"already prepared at {dest}, verify or choose a new --root")
    cached = root / "sources" / name
    fmt = None
    if source is None:
        source = cached / "source"
        if row["provider"] == "youtube":
            fmt = (cached / "format_id").read_text()
            if row["format_id"] and fmt != row["format_id"]:
                raise ValueError("unexpected cached YouTube format")
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        folder = Path(tmp)
        out = folder / f"{name}.yuv"
        details = decode(row, source, out)
        details.update(source_sha256=digest(source), i420_sha256=pixels(row, out),
                       downloaded_format=fmt, clip=row)
        for lock in dest.parent.glob("*/lock.json"):
            prior = json.loads(lock.read_text())
            if prior["clip"]["group_id"] != row["group_id"] and any(
                    details[k] == prior[k] for k in ("source_sha256", "i420_sha256")):
                raise ValueError(f"duplicate across groups with {lock}")
        (folder / "lock.json").write_text(json.dumps(details, indent=2, sort_keys=True) + "\n")
        folder.rename(dest)
    print(name, details["i420_sha256"], dest / out.name)


def locked_row(row, root):
    name = row["clip_id"]
    folder = root / "clips" / name
    lock = json.loads((folder / "lock.json").read_text())
    expected = dict(lock["clip"], i420_sha256=lock["i420_sha256"])
    if lock["downloaded_format"]:
        expected["format_id"] = lock["downloaded_format"]
    for key in FIELDS:
        if key in ("i420_sha256", "format_id") and not row[key]:
            continue
        if row[key] != expected[key]:
            raise ValueError(f"{name}: changed {key}")
    if not expected["i420_sha256"]:
        raise ValueError(f"{name}: missing lock digest")
    pixels(expected, folder / f"{name}.yuv")
    return expected


def freeze(rows, root, output):
    # The local takes may only exist on their owner's machine. Carry forward
    # pinned rows and validate every newly admitted input against its lock.
    frozen = []
    for row in rows.values():
        path = root / "clips" / row["clip_id"]
        if path.exists() or not row["i420_sha256"]:
            row = locked_row(row, root)
        frozen.append(row)
    with tempfile.TemporaryDirectory() as tmp:
        candidate = Path(tmp) / "manifest.csv"
        with candidate.open("w", encoding="utf-8", newline="") as stream:
            writer = csv.DictWriter(stream, FIELDS, lineterminator="\n")
            writer.writeheader()
            writer.writerows(frozen)
        load(candidate)
        with output.open("xb") as stream:
            stream.write(candidate.read_bytes())


def verify(row, root):
    name = row["clip_id"]
    if row != locked_row(row, root):
        raise ValueError(f"{name}: freeze the manifest before measuring")
    fps = Fraction(row["fps"])
    first, stop = interval(row)
    if fps in (30, 60):
        print(name, "verified", "Live/Recording", f"--format {row['width']}x{row['height']}@{fps}",
              "--frames", stop - first)
    else:
        print(name, "verified", "tracks.py does not support this frame rate")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--root", type=Path, default=Path("target/corpus/v1"))
    commands = parser.add_subparsers(dest="action", required=True)
    check = commands.add_parser("check")
    check.add_argument("--frozen", action="store_true")
    commands.add_parser("freeze").add_argument("output", type=Path)
    for name in ("fetch", "prepare", "verify"):
        cmd = commands.add_parser(name)
        cmd.add_argument("clip_id")
        if name == "fetch":
            cmd.add_argument("--format-id")
        if name == "prepare":
            cmd.add_argument("--input", type=Path)
    args = parser.parse_args()
    try:
        rows = load(args.manifest)
        if args.action == "check":
            pending = sum(not row["i420_sha256"] for row in rows.values())
            print(dict(Counter(row["split"] for row in rows.values())), "unpinned", pending)
            if args.frozen and pending:
                raise ValueError("unfrozen manifest")
            return
        if args.action == "freeze":
            freeze(rows, args.root, args.output)
            return
        if args.clip_id not in rows:
            raise ValueError("unknown clip")
        row = rows[args.clip_id]
        if args.action == "fetch":
            fetch(row, args.root, args.format_id)
        elif args.action == "prepare":
            prepare(row, args.root, args.input)
        else:
            verify(row, args.root)
    except (OSError, ValueError, ZeroDivisionError, csv.Error, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
