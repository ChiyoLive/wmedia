"""Public benchmark sources and declarative preprocessing. No network I/O."""
import csv
import hashlib
import math
import re
from fractions import Fraction
from pathlib import Path
from urllib.parse import quote

DEFAULT = Path(__file__).resolve().parents[2] / "datasets/av.enc.csv"
FIELDS = ("clip_id group_id content_id split media category tags provider source_id format_id license source_quality "
          "start_time_ms frame_count sample_fps crop rotate scale width height fps "
          "pixel_format").split()
# Blank for clips without a picture.
VIDEO_FIELDS = "sample_fps crop rotate scale width height fps pixel_format".split()
ANALYSIS_VERSION = "1"
LOCK_VIDEO = (
    "pixel_sha256 source_width source_height source_fps source_codec "
    "source_pixel_format source_bitrate si_mean si_p95 ti_mean ti_p95 edge_density "
    "duplicate_frame_ratio scene_cut_count luma_mean luma_stddev"
).split()
LOCK_AUDIO = "audio_sha256 source_audio_codec source_sample_rate source_channels".split()
LOCK_FIELDS = [*FIELDS, "source_sha256", *LOCK_VIDEO, *LOCK_AUDIO, "analysis_version"]
MEDIA = ("video", "audio", "both")
# Prepared sound is always interleaved stereo f32 at this rate.
SAMPLE_RATE = 48_000
QUALITIES = ("original", "lossless", "lossy", "platform", "unknown")
SPLITS = ("regression", "dev", "comparison", "validation", "test")
VIDEO_CATEGORIES = ("game", "camera", "screen", "animation", "cgi", "avatar", "composite", "synthetic")
AUDIO_CATEGORIES = ("music", "speech", "percussion", "game", "composite", "synthetic")
CATEGORIES = tuple(dict.fromkeys(VIDEO_CATEGORIES + AUDIO_CATEGORIES))
NAME = r"[a-z0-9][a-z0-9_-]*"
SOURCES = {
    "wpt-media": r"[A-Za-z0-9_-]+\.(?:mp3|wav|mp4|webm|oga)",
    "gecko-media": r"[A-Za-z0-9_-]+\.(?:mp3|wav|m4a|mp4|flac|ogg|opus)",
    "test-audio": r"[0-9]+__[A-Za-z0-9_-]+\.(?:flac|wav|mp3|ogg)",
    "flac-subset": r"\d\d - [A-Za-z0-9 (),_-]+\.flac",
    "youtube": r"[A-Za-z0-9_-]{11}",
    "aom": r"(?:a2_2k|a3_720p|b1_syn|b2_scc)/[A-Za-z0-9_-]+\.y4m",
    "xiph": r"(?:twitch/)?[A-Za-z0-9_-]+\.y4m",
    "wikimedia": r"[\w(【『][\w.,!&'();’–【】『』、！-]*\.(?:webm|flac|wav)",
    "xiph-film": r"(?:sintel|tearsofsteel|BBB|ED)/[A-Za-z0-9_-]+\.flac",
    "archive": r"[A-Za-z0-9._-]+(?:/(?!\.\.?/)[\w.,()' -]+)+\.(?:flac|wav|mp4|mkv)",
    "vcsl": r"(?:(?!\.\.?/)[\w.,# -]+/)+[\w.,# -]+\.wav",
    "itu": r"(?:[A-Za-z0-9_-]+/)*[A-Za-z0-9_.-]+\.zip",
    "itu-hevc": r"[A-Za-z0-9_.-]+\.zip",
    "blender": r"demo/movies/(?:[A-Za-z0-9_-]+/)+[A-Za-z0-9_.-]+\.(?:zip|mp4|mkv|mov)",
    "jellyfin": r"[a-z0-9-]+\.mkv",
    "jellyfin-test": r"(?:SDR|HDR/HDR10)/[A-Z0-9]+/[A-Za-z0-9 ]+\.mp4",
    "libvpx": r"vp(?:80|9[0-3]-2)-[A-Za-z0-9_-]+\.(?:webm|ivf)(?:\.md5)?",
    "libaom": r"av1-1-[A-Za-z0-9_-]+\.(?:ivf|mkv)(?:\.md5)?",
    "opus": r"[a-z0-9_-]+\.tar\.gz",
    "iso": r"compressedMp4\.zip",
}
FOLDERS = {
    "wpt-media": "https://raw.githubusercontent.com/web-platform-tests/wpt/4ad746aa56904f76f7ae069c404c66de1e30564d/media/",
    "gecko-media": "https://raw.githubusercontent.com/mozilla/gecko-dev/5836a062726f715fda621338a17b51aff30d0a8c/dom/media/test/",
    "test-audio": "https://raw.githubusercontent.com/ArtskydJ/test-audio/ba20d850a4ccdb1cb857c3d6a4ddb322ae3ab393/audio/",
    "flac-subset": "https://raw.githubusercontent.com/ietf-wg-cellar/flac-test-files/aa7b0c6cf32994c106ae517a08134c28a96ff5b2/subset/",
    "aom": "https://media.xiph.org/video/aomctc/test_set/",
    "xiph-film": "https://media.xiph.org/",
    "itu": "https://www.itu.int/wftp3/av-arch/jvt-site/draft_conformance/",
    "itu-hevc": "https://www.itu.int/wftp3/av-arch/jctvc-site/bitstream_exchange/draft_conformance/HEVC_v1/",
    "blender": "https://download.blender.org/",
    "jellyfin": "https://repo.jellyfin.org/archive/jellyfish/media/",
    "jellyfin-test": "https://repo.jellyfin.org/test-videos/",
    "libvpx": "https://storage.googleapis.com/downloads.webmproject.org/test_data/libvpx/",
    "libaom": "https://storage.googleapis.com/aom-test-data/",
    "opus": "https://opus-codec.org/static/testvectors/",
    "iso": "https://standards.iso.org/iso-iec/14496/-26/ed-2/en/",
}
VCSL_COMMIT = "c1ea7bcc3c7309650ab0da9d15c9cd1fbc4a4c7e"


def has(row, kind):
    """Whether a clip takes part in tests of "video" or "audio"."""
    return row["media"] in (kind, "both")


def only(rows, kind):
    return {name: row for name, row in rows.items() if has(row, kind)}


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
    if provider in FOLDERS:
        return FOLDERS[provider] + quote(source)
    if provider == "xiph":
        folder, sep, name = source.rpartition("/")
        return f"https://media.xiph.org/video/derf/{folder}{sep}y4m/{name}"
    if provider == "archive":
        return "https://archive.org/download/" + quote(source)
    if provider == "vcsl":
        return f"https://raw.githubusercontent.com/sgossner/VCSL/{VCSL_COMMIT}/{quote(source)}"
    # Commons hashes the original UTF-8 title before URL escaping.
    key = hashlib.md5(source.encode(), usedforsecurity=False).hexdigest()
    return f"https://upload.wikimedia.org/wikipedia/commons/{key[0]}/{key[:2]}/{quote(source)}"


def rate(value):
    if not re.fullmatch(r"[1-9][0-9]*(?:/[1-9][0-9]*)?", value):
        raise ValueError("expected a positive integer or rational frame rate")
    return Fraction(value)


def samples(row):
    """First sample frame and the one after the last, counted at SAMPLE_RATE."""
    if row["media"] == "audio":
        first = math.ceil(Fraction(int(row["start_time_ms"]) * SAMPLE_RATE, 1000))
        return first, first + int(row["frame_count"])
    # Cover exactly the selected pictures.
    fps = rate(row["fps"])
    first, stop = interval(row)
    return round(first * SAMPLE_RATE / fps), round(stop * SAMPLE_RATE / fps)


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
    if row["split"] not in SPLITS or row["media"] not in MEDIA:
        raise ValueError("invalid split or media")
    if row["category"] not in (VIDEO_CATEGORIES if has(row, "video") else AUDIO_CATEGORIES):
        raise ValueError(f"invalid category for {row['media']}")
    if row["source_quality"] not in QUALITIES:
        raise ValueError("invalid source_quality")
    tags = row["tags"].split(";") if row["tags"] else []
    names = [row["clip_id"], row["group_id"], row["content_id"], *tags]
    if len(tags) != len(set(tags)) or not all(re.fullmatch(NAME, s) for s in names):
        raise ValueError("invalid clip_id, group_id, content_id or tags")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", row["license"]):
        raise ValueError("expected license identifier or unknown")
    sizes = ("width", "height") if has(row, "video") else ()
    for field in ("start_time_ms", "frame_count", *sizes):
        if not re.fullmatch(r"[0-9]+", row[field]) or (field != "start_time_ms" and not int(row[field])):
            raise ValueError(f"invalid {field}")
    if has(row, "video"):
        validate_video(row)
    elif any(row[field] for field in VIDEO_FIELDS):
        raise ValueError("audio clips leave the picture fields blank")
    if row["media"] == "both" and row["sample_fps"]:
        raise ValueError("resampled pictures would lose their sound position")
    return source_url(row)


def validate_video(row):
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


def check_sha(row, field):
    if not re.fullmatch(r"[0-9a-f]{64}", row[field]):
        raise ValueError(f"invalid {field}")


def validate_lock(row):
    check_sha(row, "source_sha256")
    if row["analysis_version"] != ANALYSIS_VERSION:
        raise ValueError("analysis version changed, run process")
    for kind, fields, check in (("video", LOCK_VIDEO, validate_video_lock),
                                ("audio", LOCK_AUDIO, validate_audio_lock)):
        if has(row, kind):
            check(row)
        elif any(row[field] for field in fields):
            raise ValueError(f"unexpected {kind} measurements")


def validate_audio_lock(row):
    check_sha(row, "audio_sha256")
    if not row["source_audio_codec"] or row["source_channels"] not in ("1", "2"):
        raise ValueError("invalid source audio")
    if not re.fullmatch(r"[1-9][0-9]*", row["source_sample_rate"]):
        raise ValueError("invalid source_sample_rate")


def validate_video_lock(row):
    check_sha(row, "pixel_sha256")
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
                    for key in filter(None, (sha, row["pixel_sha256"], row["audio_sha256"])):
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
