"""Public benchmark sources and declarative preprocessing. No network I/O."""
import csv
import hashlib
import math
import re
from fractions import Fraction
from pathlib import Path
from urllib.parse import quote

DEFAULT = Path(__file__).resolve().parents[1] / "datasets/wmedia-bench.csv"
FIELDS = ("clip_id group_id content_id split category tags provider source_id format_id license source_quality "
          "start_time_ms frame_count sample_fps crop rotate scale width height fps "
          "pixel_format").split()
ANALYSIS_VERSION = "1"
LOCK_FIELDS = FIELDS + (
    "source_sha256 pixel_sha256 source_width source_height source_fps source_codec "
    "source_pixel_format source_bitrate si_mean si_p95 ti_mean ti_p95 edge_density "
    "duplicate_frame_ratio scene_cut_count luma_mean luma_stddev analysis_version"
).split()
QUALITIES = ("original", "lossless", "lossy", "platform", "unknown")
SPLITS = ("regression", "dev", "validation", "test")
CATEGORIES = ("game", "camera", "screen", "animation", "cgi", "avatar", "composite", "synthetic")
NAME = r"[a-z0-9][a-z0-9_-]*"
SOURCES = {
    "youtube": r"[A-Za-z0-9_-]{11}",
    "aom": r"(?:a2_2k|a3_720p|b1_syn|b2_scc)/[A-Za-z0-9_-]+\.y4m",
    "xiph": r"(?:twitch/)?[A-Za-z0-9_-]+\.y4m",
    "wikimedia": r"[\w(【『][\w.,!&'();’–【】『』、！-]*\.webm",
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
    # Commons hashes the original UTF-8 title before URL escaping.
    key = hashlib.md5(source.encode(), usedforsecurity=False).hexdigest()
    return f"https://upload.wikimedia.org/wikipedia/commons/{key[0]}/{key[:2]}/{quote(source)}"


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
    if first and not row["sample_fps"]:
        # Keep the first video PTS as a reference for inspect_frames.
        # Remove that extra picture before any transforms or output.
        ops.extend([f"trim=end_frame={stop}", f"select='eq(n,0)+gte(n,{first})'",
                    "showinfo=checksum=0", "trim=start_frame=1"])
    else:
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
    if row["source_quality"] not in QUALITIES:
        raise ValueError("invalid source_quality")
    tags = row["tags"].split(";") if row["tags"] else []
    names = [row["clip_id"], row["group_id"], row["content_id"], *tags]
    if len(tags) != len(set(tags)) or not all(re.fullmatch(NAME, s) for s in names):
        raise ValueError("invalid clip_id, group_id, content_id or tags")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", row["license"]):
        raise ValueError("expected license identifier or unknown")
    for field in ("start_time_ms", "frame_count", "width", "height"):
        if not re.fullmatch(r"[0-9]+", row[field]) or (field != "start_time_ms" and not int(row[field])):
            raise ValueError(f"invalid {field}")
    dimensions = int(row["width"]), int(row["height"])
    if row["pixel_format"] != "yuv420p" or min(dimensions) < 4 or any(n % 2 for n in dimensions):
        raise ValueError("analysis requires yuv420p and even dimensions of at least four")
    rate(row["fps"])
    if row["sample_fps"]:
        rate(row["sample_fps"])
    if row["rotate"] not in ("0", "90", "180", "270"):
        raise ValueError("invalid rotation")
    if row["scale"] not in ("none", "lanczos", "bilinear", "bicubic"):
        raise ValueError("invalid scale")
    check_geometry(row)
    return source_url(row)


def validate_lock(row):
    for field in ("source_sha256", "pixel_sha256"):
        if not re.fullmatch(r"[0-9a-f]{64}", row[field]):
            raise ValueError(f"invalid {field}")
    if row["analysis_version"] != ANALYSIS_VERSION:
        raise ValueError("analysis version changed, run process")
    rate(row["source_fps"])
    for key in ("source_width", "source_height", "source_bitrate"):
        if key == "source_bitrate" and not row[key]:
            continue
        if not re.fullmatch(r"[1-9][0-9]*", row[key]):
            raise ValueError(f"invalid {key}")
    if not row["source_codec"] or not row["source_pixel_format"]:
        raise ValueError("missing source details")
    check_geometry(row, (int(row["source_width"]), int(row["source_height"])))
    for key in ("si_mean", "si_p95", "ti_mean", "ti_p95", "edge_density",
                "duplicate_frame_ratio", "luma_mean", "luma_stddev"):
        value = float(row[key])
        if not math.isfinite(value) or value < 0:
            raise ValueError(f"invalid {key}")
    if any(float(row[k]) > 1 for k in ("edge_density", "duplicate_frame_ratio")):
        raise ValueError("ratio exceeds one")
    if float(row["luma_mean"]) > 255 or float(row["luma_stddev"]) > 127.5:
        raise ValueError("invalid 8-bit luma statistics")
    if not 0 <= int(row["scene_cut_count"]) < int(row["frame_count"]):
        raise ValueError("invalid scene cut count")


def load(path, *, locked=False):
    clips, groups, contents, owners, pins = {}, {}, {}, {}, {}
    with path.open(encoding="utf-8", newline="") as stream:
        reader = csv.DictReader(stream, strict=True)
        if reader.fieldnames != (LOCK_FIELDS if locked else FIELDS):
            raise ValueError(f"{path}: unexpected CSV header")
        for row in reader:
            try:
                url = validate(row)
                name, group = row["clip_id"], row["group_id"]
                content, split = row["content_id"], row["split"]
                if name in clips:
                    raise ValueError("duplicate clip_id")
                if groups.setdefault(group, content) != content:
                    raise ValueError(f"group {group} crosses content IDs")
                if contents.setdefault(content, split) != split:
                    raise ValueError(f"content {content} crosses splits")
                if owners.setdefault(url, group) != group:
                    raise ValueError("source crosses groups")
                if locked:
                    validate_lock(row)
                    sha = row["source_sha256"]
                    for key in (sha, row["pixel_sha256"]):
                        if owners.setdefault(key, group) != group:
                            raise ValueError("identical bytes cross groups")
                    if pins.setdefault((url, row["format_id"]), sha) != sha:
                        raise ValueError("conflicting source hashes for one rendition")
                clips[name] = row
            except ValueError as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
    if not clips:
        raise ValueError("empty manifest")
    return clips
