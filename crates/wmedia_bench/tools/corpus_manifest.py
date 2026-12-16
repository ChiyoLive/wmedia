"""Public benchmark sources and declarative preprocessing. No network I/O."""
import csv
import hashlib
import math
import re
from fractions import Fraction
from pathlib import Path

DEFAULT = Path(__file__).resolve().parents[1] / "datasets/v1.csv"
FIELDS = ("clip_id group_id split category tags provider source_id format_id license "
          "start_time_ms frame_count sample_fps crop rotate scale width height fps "
          "pixel_format source_sha256 pixel_sha256").split()
SPLITS = ("regression", "dev", "validation", "test")
CATEGORIES = ("game", "camera", "screen", "animation", "cgi", "avatar", "composite", "synthetic")
NAME = r"[a-z0-9][a-z0-9_-]*"
SOURCES = {
    "youtube": r"[A-Za-z0-9_-]{11}",
    "aom": r"(?:a2_2k|b1_syn|b2_scc)/[A-Za-z0-9_-]+\.y4m",
    "xiph": r"(?:twitch/)?[A-Za-z0-9_-]+\.y4m",
    "wikimedia": r"[A-Z0-9][A-Za-z0-9_-]*\.webm",
}


def source_url(row):
    provider, source = row["provider"], row["source_id"]
    if provider not in SOURCES or not re.fullmatch(SOURCES[provider], source):
        raise ValueError("invalid provider or source_id")
    if provider == "youtube":
        if not re.fullmatch(r"[0-9]+", row["format_id"]):
            raise ValueError("YouTube requires a numeric format_id")
        return "https://www.youtube.com/watch?v=" + source
    if row["format_id"]:
        raise ValueError("format_id is only for YouTube")
    if provider == "aom":
        return "https://media.xiph.org/video/aomctc/test_set/" + source
    if provider == "xiph":
        folder, sep, name = source.rpartition("/")
        return f"https://media.xiph.org/video/derf/{folder}{sep}y4m/{name}"
    # Commons shards original files by MD5 of the canonical underscore title.
    key = hashlib.md5(source.encode(), usedforsecurity=False).hexdigest()
    return f"https://upload.wikimedia.org/wikipedia/commons/{key[0]}/{key[:2]}/{source}"


def rate(value):
    if not re.fullmatch(r"[1-9][0-9]*(?:/[1-9][0-9]*)?", value):
        raise ValueError("expected a positive integer or rational frame rate")
    return Fraction(value)


def interval(row):
    fps = rate(row["sample_fps"] or row["fps"])
    first = math.ceil(int(row["start_time_ms"]) * fps / 1000)
    return first, first + int(row["frame_count"])


def crop_box(row):
    if not row["crop"]:
        return None
    if not re.fullmatch(r"[0-9]+(:[0-9]+){3}", row["crop"]):
        raise ValueError("expected crop x:y:width:height")
    box = tuple(map(int, row["crop"].split(":")))
    if any(n % 2 for n in box) or min(box[2:]) == 0:
        raise ValueError("crop must be aligned to 4:2:0 with positive dimensions")
    return box


def check_geometry(row, source_size=None):
    # FFmpeg may silently shift an out-of-bounds crop back inside the picture.
    if box := crop_box(row):
        x, y, w, h = box
        if source_size and (x + w > source_size[0] or y + h > source_size[1]):
            raise ValueError("crop exceeds source dimensions")
        width, height = w, h
    elif source_size:
        width, height = source_size
    else:
        return
    if row["rotate"] in ("90", "270"):
        width, height = height, width
    if row["scale"] == "none" and (width, height) != (int(row["width"]), int(row["height"])):
        raise ValueError("unexpected dimensions without explicit scaling")


def filters(row):
    first, stop = interval(row)
    ops = []
    if row["sample_fps"]:
        ops.append(f"fps={rate(row['sample_fps'])}")
    ops.extend([f"trim=start_frame={first}:end_frame={stop}", "showinfo=checksum=0"])
    if box := crop_box(row):
        x, y, w, h = box
        ops.append(f"crop={w}:{h}:{x}:{y}:exact=1")
    rotation = {"0": [], "90": ["transpose=clock"], "180": ["hflip", "vflip"],
                "270": ["transpose=cclock"]}
    ops.extend(rotation[row["rotate"]])
    if row["scale"] != "none":
        ops.append(f"scale={int(row['width'])}:{int(row['height'])}:flags={row['scale']}")
    return ",".join(ops)


def validate(row):
    if None in row or None in row.values():
        raise ValueError("wrong column count")
    if row["split"] not in SPLITS or row["category"] not in CATEGORIES:
        raise ValueError("invalid split or category")
    tags = row["tags"].split(";") if row["tags"] else []
    names = [row["clip_id"], row["group_id"], *tags]
    if len(tags) != len(set(tags)) or not all(re.fullmatch(NAME, s) for s in names):
        raise ValueError("invalid clip_id, group_id or tags")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", row["license"]):
        raise ValueError("expected license identifier or unknown")
    for field in ("start_time_ms", "frame_count", "width", "height"):
        if not re.fullmatch(r"[0-9]+", row[field]) or (field != "start_time_ms" and not int(row[field])):
            raise ValueError(f"invalid {field}")
    if row["pixel_format"] != "yuv420p" or any(int(row[k]) % 2 for k in ("width", "height")):
        raise ValueError("expected even dimensions and yuv420p")
    rate(row["fps"])
    if row["sample_fps"]:
        rate(row["sample_fps"])
    if row["rotate"] not in ("0", "90", "180", "270"):
        raise ValueError("invalid rotation")
    if row["scale"] not in ("none", "lanczos", "bilinear", "bicubic"):
        raise ValueError("invalid scale")
    check_geometry(row)
    for field in ("source_sha256", "pixel_sha256"):
        if row[field] and not re.fullmatch(r"[0-9a-f]{64}", row[field]):
            raise ValueError(f"invalid {field}")
    return source_url(row)


def load(path):
    clips, groups, owners, pins = {}, {}, {}, {}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, strict=True)
        if reader.fieldnames != FIELDS:
            raise ValueError("unexpected CSV header")
        for row in reader:
            try:
                url = validate(row)
                name, group, split = row["clip_id"], row["group_id"], row["split"]
                if name in clips:
                    raise ValueError("duplicate clip_id")
                if groups.setdefault(group, split) != split:
                    raise ValueError(f"group {group} crosses splits")
                for key in (url, row["source_sha256"], row["pixel_sha256"]):
                    if key and owners.setdefault(key, group) != group:
                        raise ValueError("source or identical bytes cross groups")
                sha = row["source_sha256"]
                if sha and pins.setdefault((url, row["format_id"]), sha) != sha:
                    raise ValueError("conflicting source hashes for one rendition")
                clips[name] = row
            except ValueError as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not clips:
        raise ValueError("empty manifest")
    return clips
