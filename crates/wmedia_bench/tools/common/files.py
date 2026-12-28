"""Lock original media files for discovery, seeking and playback. See datasets/README.md."""
import argparse
import csv
from fractions import Fraction
import hashlib
import json
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import zipfile

import corpus
import corpus_manifest as clips
import remote_zip
import streams

DEFAULT = clips.DEFAULT.with_name("av.file.csv")
FIELDS = "file_id group_id content_id split provider source_id format_id member license tags".split()
LOCK_FIELDS = [*FIELDS, *("file_sha256 file_bytes container media audio_tracks video_tracks other_tracks "
                         "attachments start duration index tracks_json reference_json analysis_version").split()]
VERSION = "1"
DEVELOPMENT = ("dev", "regression")
SPLITS = (*DEVELOPMENT, "validation", "test")
COUNTS = {"audio": "audio_tracks", "video": "video_tracks", "other": "other_tracks", "attachment": "attachments"}
FORMATS = {"mov": "mp4", "matroska": "matroska", "mpegts": "ts", "ogg": "ogg",
           "mp3": "mp3", "flac": "flac", "wav": "wav", "flv": "flv"}
LOSSLESS = {"flac", "pcm_u8", "pcm_s16le", "pcm_s24le", "pcm_s32le", "pcm_f32le"}
PROBE = ["-v", "error", "-protocol_whitelist", "file", "-format_whitelist", ",".join(FORMATS)]


def compact(value):
    return json.dumps(value, allow_nan=False, separators=(",", ":"), sort_keys=True, ensure_ascii=False)


def source_key(row):
    return clips.source_url(row), row["format_id"], row["member"]


def validate(row):
    if None in row or None in row.values():
        raise ValueError("wrong column count")
    tags = row["tags"].split(";") if row["tags"] else []
    names = [row[k] for k in ("file_id", "group_id", "content_id")]
    if len(tags) != len(set(tags)) or any(not re.fullmatch(clips.NAME, s) for s in names + tags):
        raise ValueError("invalid ID or tags")
    if row["split"] not in SPLITS or not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", row["license"]):
        raise ValueError("invalid split or license")
    url, _, member = source_key(row)
    if row["provider"] == "iso":
        if not re.fullmatch(r"[A-Za-z0-9_.-]+\.mp4", member):
            raise ValueError("expected a single ISO MP4 member")
    elif member or url.endswith(streams.ARCHIVES):
        raise ValueError("only the ISO archive has a member in this version")


def counts(tracks):
    kinds = [t["kind"] for t in tracks]
    if not ("audio" in kinds or "video" in kinds) or set(kinds) - COUNTS.keys():
        raise ValueError("invalid track kinds")
    media = "both" if "audio" in kinds and "video" in kinds else "audio" if "audio" in kinds else "video"
    return {"media": media, **{field: str(kinds.count(k)) for k, field in COUNTS.items()}}


def reference(track, frames, digest):
    return dict(sample_rate=track["sample_rate"], channels=track["channels"], valid_frames=frames,
                pcm_format="f32le", pcm_sha256=digest)


def validate_lock(row):
    if row["analysis_version"] != VERSION or row["container"] not in FORMATS.values():
        raise ValueError("unknown container or analysis version")
    if row["index"] not in ("", "seektable") or row["index"] and row["container"] != "flac":
        raise ValueError("invalid index")
    clips.check_sha(row, "file_sha256")
    if not re.fullmatch(r"[1-9][0-9]*", row["file_bytes"]):
        raise ValueError("invalid size")
    for field in ("start", "duration"):
        value = row[field]
        if value and (str(Fraction(value)) != value or (field == "duration" and Fraction(value) < 0)):
            raise ValueError("invalid time")
    tracks, refs = (json.loads(row[k]) for k in ("tracks_json", "reference_json"))
    if (not isinstance(tracks, list) or not isinstance(refs, dict) or compact(tracks) != row["tracks_json"]
            or compact(refs) != row["reference_json"]):
        raise ValueError("expected canonical track and reference JSON")
    if any(row[k] != v for k, v in counts(tracks).items()):
        raise ValueError("wrong track counts")
    expected = {}
    for i, track in enumerate(tracks):
        if (type(track["ordinal"]) is not int or track["ordinal"] != i
                or not isinstance(track["codec"], str) or not track["codec"]
                or not isinstance(track["time_base"], str) or Fraction(track["time_base"]) <= 0
                or type(track["default"]) is not bool):
            raise ValueError("invalid track")
        for field in ("track_id", "start", "duration"):
            if track[field] is not None and type(track[field]) is not int:
                raise ValueError("invalid track time or ID")
        for field in ("profile", "language"):
            if track[field] is not None and not isinstance(track[field], str):
                raise ValueError("invalid profile or language")
        if track["kind"] != "audio":
            continue
        if track["channel_layout"] is not None and not isinstance(track["channel_layout"], str):
            raise ValueError("invalid channel layout")
        for field in ("channels", "sample_rate", "bit_depth"):
            n = track[field]
            if n is not None and (type(n) is not int or n < 1):
                raise ValueError("invalid audio format")
        if track["codec"] in LOSSLESS:
            ref = refs[str(i)]
            clips.check_sha(ref, "pcm_sha256")
            frames = ref["valid_frames"]
            if type(frames) is not int or frames < 1 or not track["channels"] or not track["sample_rate"]:
                raise ValueError("invalid PCM reference")
            expected[str(i)] = reference(track, frames, ref["pcm_sha256"])
    if refs != expected:
        raise ValueError("mismatched PCM reference")


def load(path, *, locked=False):
    rows = {}
    with path.open(encoding="utf-8", newline="") as file:
        reader = csv.DictReader(file, strict=True)
        if reader.fieldnames != (LOCK_FIELDS if locked else FIELDS):
            raise ValueError(f"{path}: unexpected columns")
        for row in reader:
            try:
                validate(row)
                if locked:
                    validate_lock(row)
                if row["file_id"] in rows:
                    raise ValueError("duplicate file_id")
            except (ValueError, ZeroDivisionError, KeyError, TypeError) as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
            rows[row["file_id"]] = row
    if not rows:
        raise ValueError(f"{path}: empty recipe")
    return rows


def isolation(rows, raw, encoded):
    """A zip URL alone does not identify a recording. Each member can be a different work."""
    groups, contents, owners, pins = {}, {}, {}, {}
    seen, digests = set(), set()
    shared = {(clips.source_url(r), r["format_id"], member) for r in encoded
              for member in r["members"].split("|")}
    streams_used = {r["stream_sha256"] for r in encoded}

    def assign(row, key, sha):
        group, content, split = (row[k] for k in ("group_id", "content_id", "split"))
        if groups.setdefault(group, content) != content or contents.setdefault(content, split) != split:
            raise ValueError(f"inconsistent work or split for {group}")
        if owners.setdefault(key, group) != group or sha and owners.setdefault(sha, group) != group:
            raise ValueError(f"source or identical bytes cross groups at {group}")
        if sha and pins.setdefault(key, sha) != sha:
            raise ValueError(f"inconsistent source hashes at {group}")

    for row in raw:
        assign(row, (clips.source_url(row), row["format_id"], ""), row["source_sha256"])
    for name, row in rows.items():
        key, sha = source_key(row), row.get("file_sha256")
        assign(row, key, sha)
        if key in seen or sha and sha in digests:
            raise ValueError(f"{name}: duplicate complete file")
        if row["split"] not in DEVELOPMENT and (key in shared or sha in streams_used):
            raise ValueError(f"{name}: decoder inputs cannot be holdouts")
        seen.add(key)
        if sha:
            digests.add(sha)


def check_sources(rows):
    raw = clips.load(clips.DEFAULT.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(clips.load(clips.DEFAULT), raw)
    isolation(rows, raw.values(), streams.pinned().values())


def pinned(path=DEFAULT):
    locked = load(path.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(path), locked, FIELDS)
    check_sources(locked)
    return locked


def checked(row, path):
    if path.stat().st_size != int(row["file_bytes"]):
        raise ValueError(f"{row['file_id']}: file size differs from lock")
    corpus.digest(path, row["file_sha256"])
    return path


def source_path(row, root):
    url, _, member = source_key(row)
    if not member:
        return corpus.source_path(row, root)
    # Share the exact cache identity used for ISO members by streams.py.
    return root / "sources" / hashlib.sha256(f"{url}#{member}".encode()).hexdigest() / "source"


def fetch(row, root):
    path = source_path(row, root)
    if not path.is_file():
        if row["member"]:
            url, _, member = source_key(row)
            archive, _ = remote_zip.archive(url)
            matches = [i for i in archive.infolist() if i.filename.rpartition("/")[2] == member]
            if len(matches) != 1:
                raise ValueError(f"{member}: missing or ambiguous member")
            path.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
                out = Path(tmp) / "source"
                with archive.open(matches[0]) as data, out.open("wb") as file:
                    shutil.copyfileobj(data, file)
                if "file_sha256" in row:
                    checked(row, out)
                out.replace(path)
        else:
            corpus.fetch(row | {"source_sha256": row.get("file_sha256")}, root)
    return path


def file_path(row, root):
    return root / "files" / row["file_sha256"]


def sync(row, root):
    source = checked(row, fetch(row, root))
    path = file_path(row, root)
    if not path.exists():
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
            link = Path(tmp) / "file"
            try:
                os.link(source, link)
            except OSError:
                shutil.copyfile(source, link)
            checked(row, link).replace(path)
    return checked(row, path)


def stream_info(raw):
    disposition = raw.get("disposition", {})
    kind = raw["codec_type"]
    if disposition.get("attached_pic") or kind == "attachment":
        kind = "attachment"
    elif kind not in COUNTS:
        kind = "other"
    result = dict(ordinal=raw["index"], kind=kind, codec=raw.get("codec_name", "unknown"),
                  profile=raw.get("profile"), track_id=int(raw["id"], 0) if raw.get("id") else None,
                  language=raw.get("tags", {}).get("language"), default=bool(disposition.get("default")),
                  time_base=raw["time_base"], start=raw.get("start_pts"), duration=raw.get("duration_ts"))
    if kind == "audio":
        bits = raw.get("bits_per_raw_sample") or raw.get("bits_per_sample")
        result.update(sample_rate=int(raw.get("sample_rate", 0)) or None, channels=raw.get("channels") or None,
                      channel_layout=raw.get("channel_layout"), bit_depth=int(bits or 0) or None)
    return result


def pcm_reference(path, track):
    """Hash independent interleaved f32 without holding a long recording in memory."""
    cmd = ["ffmpeg", "-nostdin", "-xerror", *PROBE, "-i", path, "-map", f"0:{track['ordinal']}",
           "-c:a", "pcm_f32le", "-f", "f32le", "-"]
    sha, size = hashlib.sha256(), 0
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        while data := proc.stdout.read(1 << 18):
            sha.update(data)
            size += len(data)
    frames, rest = divmod(size, track["channels"] * 4)
    if proc.returncode or not frames or rest:
        raise ValueError(f"{path}: incomplete reference audio")
    return reference(track, frames, sha.hexdigest())


def index_kind(path, container):
    if container == "flac":
        with path.open("rb") as file:
            if file.read(4) == b"fLaC":
                while len(header := file.read(4)) == 4:
                    size = int.from_bytes(header[1:], "big")
                    if header[0] & 127 == 3 and size >= 18 and size % 18 == 0:
                        return "seektable"
                    if header[0] & 128:
                        break
                    file.seek(size, 1)
    return ""


def analyze(row, path):
    raw = json.loads(subprocess.check_output(["ffprobe", *PROBE, "-show_streams", "-show_format",
                                             "-of", "json", path]))
    info = raw["format"]
    container = FORMATS[info["format_name"].split(",")[0]]
    tracks = [stream_info(t) for t in raw["streams"]]
    refs = {str(t["ordinal"]): pcm_reference(path, t)
            for t in tracks if t["kind"] == "audio" and t["codec"] in LOSSLESS}

    def seconds(field):
        return str(Fraction(info[field])) if field in info else ""

    return row | counts(tracks) | dict(file_sha256=corpus.digest(path), file_bytes=str(path.stat().st_size),
                                      container=container, start=seconds("start_time"), duration=seconds("duration"),
                                      index=index_kind(path, container), tracks_json=compact(tracks),
                                      reference_json=compact(refs), analysis_version=VERSION)


def update(path, rows, chosen, root):
    keep = {k: v for k, v in rows.items() if k not in chosen}
    lock = load(path, locked=True) if keep else {}
    result = {k: lock[k] for k in keep if k in lock}
    corpus.check_pair(keep, result, FIELDS)
    for name, row in chosen.items():
        print(f"processing {name}", flush=True)
        result[name] = analyze(row, fetch(row, root))
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        candidate = Path(tmp) / path.name
        with candidate.open("w", encoding="utf-8", newline="") as file:
            writer = csv.DictWriter(file, LOCK_FIELDS, lineterminator="\n")
            writer.writeheader()
            writer.writerows(result[k] for k in rows)
        checked_rows = load(candidate, locked=True)
        corpus.check_pair(rows, checked_rows, FIELDS)
        check_sources(checked_rows)
        candidate.replace(path)


def filters(parser, *, prepare=False):
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--file" if prepare else "--input", dest="input", action="append")
    parser.add_argument("--split", choices=SPLITS if prepare else DEVELOPMENT, action="append")
    parser.add_argument("--media", choices=("audio", "video", "both"))
    for field in ("provider", "content-id", "tag", "container", "codec"):
        parser.add_argument("--" + field, action="append")


def select(rows, args, *, inspect=False):
    if not inspect and not (args.input or args.split):
        raise ValueError("choose at least one --input or an explicit --split")
    if len(set(args.input or ())) != len(args.input or ()):
        raise ValueError("duplicate input")
    if not inspect and set(args.split or ()) - set(DEVELOPMENT):
        raise ValueError("holdout files are closed")
    if any((args.media, args.container, args.codec)) and "tracks_json" not in next(iter(rows.values())):
        raise ValueError("select process inputs by recipe fields only")

    def matches(r):
        if not inspect and r["split"] not in DEVELOPMENT:
            return False
        if any(getattr(args, field) and r[field] not in getattr(args, field)
               for field in ("split", "content_id", "provider", "container")):
            return False
        if args.tag and not set(args.tag).intersection(r["tags"].split(";")):
            return False
        if args.media and r["media"] not in (args.media, "both"):
            return False
        if args.codec and not any(t["codec"] in args.codec and t["kind"] != "attachment"
                                  and (args.media in (None, "both") or t["kind"] == args.media)
                                  for t in json.loads(r["tracks_json"])):
            return False
        return True

    result = {name: r for name, r in rows.items() if (not args.input or name in args.input) and matches(r)}
    if missing := set(args.input or ()) - set(result):
        raise ValueError(f"unmatched or closed files: {', '.join(sorted(missing))}")
    if not result:
        raise ValueError("no matching files")
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "report", "process", "sync", "verify"))
    parser.add_argument("csv", nargs="?", type=Path, default=DEFAULT)
    filters(parser, prepare=True)
    args = parser.parse_args()
    root = args.root.expanduser()
    try:
        if args.action == "process":
            rows = load(args.csv)
            check_sources(rows)
            update(args.csv.with_suffix(".lock.csv"), rows, select(rows, args), root)
            return
        rows = pinned(args.csv)
        chosen = select(rows, args, inspect=args.action in ("check", "report"))
        if args.action == "report":
            for name, r in chosen.items():
                codecs = ",".join(t["codec"] for t in json.loads(r["tracks_json"]))
                print(name, r["split"], r["container"], codecs, r["file_bytes"], r["tags"])
        if args.action == "sync":
            for row in chosen.values():
                print(row["file_id"], sync(row, root))
        if args.action == "verify":
            for row in chosen.values():
                checked(row, source_path(row, root))
                checked(row, file_path(row, root))
        print(f"{len(rows)} locked files, {len(chosen)} selected, {sum(int(r['file_bytes']) for r in chosen.values())} bytes")
    except (OSError, ValueError, KeyError, csv.Error, subprocess.CalledProcessError, zipfile.BadZipFile) as error:
        sys.exit(str(error))


if __name__ == "__main__":
    main()
