"""Prepare reproducible encoder inputs from public sources."""
import argparse
import csv
import hashlib
import json
import re
import subprocess
import tempfile
from collections import Counter
from fractions import Fraction
from pathlib import Path

from corpus_manifest import (DEFAULT, FIELDS, SPLITS, check_geometry, filters, interval,
                             load, rate, source_url)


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
        digest(out, row["source_sha256"])
        return
    out.parent.mkdir(parents=True, exist_ok=True)
    url = source_url(row)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        if row["provider"] == "youtube":
            cmd = ["yt-dlp", "--ignore-config", "--no-playlist", "-f", row["format_id"],
                   "-o", "source", url]
        else:
            cmd = ["curl", "--disable", "--silent", "--show-error", "--fail", "--location", "--proto", "=https",
                   "--output", "source", url]
        subprocess.run(cmd, cwd=tmp, check=True)
        path = Path(tmp) / "source"
        if not path.stat().st_size:
            raise ValueError("empty download")
        digest(path, row["source_sha256"])
        path.rename(out)
    print(out)


def inspect_frames(row, log):
    first, stop = interval(row)
    fps = rate(row["sample_fps"] or row["fps"])
    info = [line for line in log.splitlines() if "Parsed_showinfo_" in line]
    configs = [m.groups() for line in info if (m := re.search(
        r"config in time_base:\s*([0-9/]+), frame_rate:\s*([0-9/]+)", line))]
    if len(configs) != 1 or Fraction(configs[0][1]) != fps:
        raise ValueError("unexpected or changing frame rate")
    tick = Fraction(configs[0][0])
    frames = [line for line in info if " pts:" in line]
    if tick <= 0 or tick * fps > 1 or len(frames) != stop - first:
        raise ValueError("invalid time base or truncated clip")
    # A remux can carry millisecond timestamps on a much finer time base.
    tolerance = min(Fraction(1, 1000), 1 / (4 * fps))
    max_error = Fraction(0)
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
        max_error = max(max_error, abs(int(stamp[1]) * tick - index / fps))
        if max_error > tolerance:
            raise ValueError(f"non-CFR timestamp at display index {index}")
    return dict(first_frame=first, source_size=geometry, time_base=str(tick),
                max_pts_error_seconds=str(max_error),
                color=sorted({s.split("] ", 1)[-1] for s in info if "color_range:" in s}))


def decode(row, source, output):
    graph = filters(row)
    args = ["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-xerror",
            "-protocol_whitelist", "file", "-noautorotate", "-i", source, "-map", "0:v:0",
            "-vf", graph, "-fps_mode", "passthrough", "-pix_fmt", "+yuv420p",
            "-f", "rawvideo", output]
    run = subprocess.run(args, stderr=subprocess.PIPE, text=True, errors="replace")
    if run.returncode:
        raise ValueError(run.stderr[-700:])
    details = inspect_frames(row, run.stderr)
    details.update(filters=graph, ffmpeg=subprocess.check_output(
        ["ffmpeg", "-version"], text=True).splitlines()[0])
    return details


def pixels(row, path):
    size = int(row["width"]) * int(row["height"]) * 3 // 2
    if path.stat().st_size != int(row["frame_count"]) * size:
        raise ValueError("unexpected yuv420p byte count")
    return digest(path, row["pixel_sha256"])


def prepare(row, root):
    name = row["clip_id"]
    source = source_path(row, root)
    dest = root / "clips" / name
    if dest.exists():
        raise ValueError(f"already prepared at {dest}, verify or choose a new --root")
    sha = digest(source, row["source_sha256"])
    dest.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=dest.parent) as tmp:
        folder = Path(tmp)
        out = folder / f"{name}.yuv"
        details = decode(row, source, out)
        pinned = dict(row, source_sha256=sha, pixel_sha256=pixels(row, out))
        for path in dest.parent.glob("*/lock.json"):
            prior = json.loads(path.read_text())["clip"]
            if prior["group_id"] != row["group_id"] and any(
                    pinned[k] == prior[k] for k in ("source_sha256", "pixel_sha256")):
                raise ValueError(f"duplicate across groups with {path}")
        details["clip"] = pinned
        (folder / "lock.json").write_text(json.dumps(details, indent=2, sort_keys=True) + "\n")
        folder.rename(dest)
    print(name, pinned["pixel_sha256"], dest / out.name)


def locked_row(row, root):
    name = row["clip_id"]
    folder = root / "clips" / name
    pinned = json.loads((folder / "lock.json").read_text())["clip"]
    for key in FIELDS:
        if key in ("source_sha256", "pixel_sha256") and not row[key]:
            continue
        if row[key] != pinned[key]:
            raise ValueError(f"{name}: changed {key}")
    if not frozen(pinned):
        raise ValueError(f"{name}: missing lock digest")
    pixels(pinned, folder / f"{name}.yuv")
    return pinned


def frozen(row):
    return bool(row["source_sha256"] and row["pixel_sha256"])


def freeze(rows, root, output):
    with tempfile.TemporaryDirectory() as tmp:
        candidate = Path(tmp) / "manifest.csv"
        with candidate.open("w", encoding="utf-8", newline="") as stream:
            writer = csv.DictWriter(stream, FIELDS, lineterminator="\n")
            writer.writeheader()
            writer.writerows(locked_row(row, root) for row in rows.values())
        load(candidate)
        with output.open("xb") as stream:
            stream.write(candidate.read_bytes())


def verify(row, root):
    name = row["clip_id"]
    if row != locked_row(row, root):
        raise ValueError(f"{name}: freeze the manifest before measuring")
    fps = rate(row["fps"])
    if fps in (30, 60) and int(row["frame_count"]) >= 41:
        print(name, "verified", "Live/Recording", f"--format {row['width']}x{row['height']}@{fps}",
              "--frames", row["frame_count"])
    else:
        print(name, "verified", "unsupported by tracks.py")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--root", type=Path, default=Path("target/corpus/public-v1"))
    commands = parser.add_subparsers(dest="action", required=True)
    commands.add_parser("check").add_argument("--frozen", action="store_true")
    commands.add_parser("freeze").add_argument("output", type=Path)
    commands.add_parser("sync", help="fetch and prepare a split").add_argument("split", choices=SPLITS)
    for name in ("fetch", "prepare", "verify"):
        commands.add_parser(name).add_argument("clip_id")
    args = parser.parse_args()
    try:
        rows = load(args.manifest)
        if args.action == "check":
            pending = sum(not frozen(row) for row in rows.values())
            print(dict(Counter(row["split"] for row in rows.values())), "unpinned", pending)
            if args.frozen and pending:
                raise ValueError("unfrozen manifest")
        elif args.action == "freeze":
            freeze(rows, args.root, args.output)
        elif args.action == "sync":
            selected = [row for row in rows.values() if row["split"] == args.split]
            if not selected:
                raise ValueError("empty split")
            for row in selected:
                if not (args.root / "clips" / row["clip_id"]).exists():
                    fetch(row, args.root)
                    prepare(row, args.root)
                if frozen(row):
                    verify(row, args.root)
                else:
                    locked_row(row, args.root)
                    print(row["clip_id"], "prepared, pending freeze")
        elif args.clip_id not in rows:
            raise ValueError("unknown clip")
        else:
            action = {"fetch": fetch, "prepare": prepare, "verify": verify}[args.action]
            action(rows[args.clip_id], args.root)
    except (OSError, ValueError, ZeroDivisionError, csv.Error, subprocess.CalledProcessError) as error:
        parser.error(str(error))


if __name__ == "__main__":
    main()
