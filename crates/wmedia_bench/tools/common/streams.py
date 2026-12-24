"""Prepare the encoded streams that decoders are tested with. See datasets/README.md."""
import argparse
import csv
import hashlib
from pathlib import Path, PurePosixPath
import shlex
import shutil
import subprocess
import sys
import tempfile
import zipfile

import corpus
import corpus_manifest

DEFAULT = Path(__file__).resolve().parents[2] / "datasets/video.dec.csv"
FIELDS = ("stream_id,set,codec,container,profile,width,height,fps,pixel_format,frames,needs,"
          "source,recipe,stream_sha256,pixel_sha256").split(",")
SETS = ("conformance", "speed")
CODECS = ("h264",)
CONTAINERS = ("annexb",)
# Parts of a standard that a decoder may lack. It must then say so.
NEEDS = ("", "interlaced", "chroma_format", "bit_depth", "slice_groups", "sp_si")
ENCODERS = ("ffmpeg", "wmedia")


def check(row):
    """Reject anything that a later step would misread."""
    name = row["stream_id"]
    for field, allowed in (("set", SETS), ("codec", CODECS), ("container", CONTAINERS), ("needs", NEEDS)):
        if row[field] not in allowed:
            raise ValueError(f"{name}: unknown {field} {row[field]!r}")
    for field in ("width", "height", "frames"):
        if int(row[field]) < 1:
            raise ValueError(f"{name}: invalid {field}")
    for field in ("stream_sha256", "pixel_sha256"):
        if row[field] and (len(row[field]) != 64 or set(row[field]) - set("0123456789abcdef")):
            raise ValueError(f"{name}: invalid {field}")
    if row["set"] == "conformance":
        if not row["source"].startswith("https://") or not row["recipe"]:
            raise ValueError(f"{name}: expected an https archive and the names in it")
    else:
        corpus_manifest.rate(row["fps"])
        if row["recipe"].split(" ", 1)[0] not in ENCODERS:
            raise ValueError(f"{name}: the recipe must start with one of {', '.join(ENCODERS)}")
    return row


def load(path=DEFAULT, *, complete=True):
    with path.open(newline="", encoding="utf-8") as file:
        reader = csv.DictReader(file)
        if reader.fieldnames != FIELDS:
            raise ValueError(f"{path}: unexpected columns")
        rows = {}
        for row in reader:
            check(row)
            if row["stream_id"] in rows:
                raise ValueError(f"duplicate stream {row['stream_id']}")
            # A stream without pictures can only show that a decoder rejects it.
            if complete and not (row["stream_sha256"] and (row["pixel_sha256"] or row["needs"])):
                raise ValueError(f"{row['stream_id']}: run the lock action first")
            rows[row["stream_id"]] = row
    return rows


def write(path, rows):
    with path.open("w", newline="", encoding="utf-8") as file:
        writer = csv.DictWriter(file, FIELDS, lineterminator="\n")
        writer.writeheader()
        writer.writerows(rows.values())


def select(rows, args):
    chosen = {k: r for k, r in rows.items() if (not args.stream or k in args.stream)
              and (not args.set or r["set"] == args.set) and (not args.codec or r["codec"] == args.codec)}
    if missing := set(args.stream or ()) - set(chosen):
        raise ValueError(f"unmatched streams: {', '.join(sorted(missing))}")
    if not chosen:
        raise ValueError("no matching streams")
    return chosen


def add_selection(parser):
    parser.add_argument("--root", type=Path, default=corpus.cache_root(),
                        help="cache directory (default: WMEDIA_CORPUS_DIR or ~/.cache/wmedia/corpus)")
    parser.add_argument("--stream", action="append", help="only these streams")
    parser.add_argument("--set", choices=SETS)
    parser.add_argument("--codec", choices=CODECS)


def stream_path(row, root):
    return root / "streams" / f"{row['stream_sha256']}.{row['codec']}"


def unpack(row, folder, names):
    """Download the archive of a conformance stream and extract some files by their base name."""
    archive = folder / "archive.zip"
    subprocess.run(["curl", "--disable", "--silent", "--show-error", "--fail", "--location", "--retry", "3",
                    "--proto", "=https", "--output", archive, row["source"]], check=True)
    found = []
    with zipfile.ZipFile(archive) as file:
        members = {PurePosixPath(i.filename.replace("\\", "/")).name: i for i in file.infolist() if not i.is_dir()}
        for n, name in enumerate(names):
            if name not in members:
                raise ValueError(f"{row['stream_id']}: no {name} in the archive")
            found.append(folder / f"member{n}")
            with file.open(members[name]) as source, found[-1].open("wb") as out:
                shutil.copyfileobj(source, out, 1 << 20)
    return found


def encode(row, folder, root, wmedia):
    """Encode a clip of the corpus as the recipe says."""
    clip = corpus_manifest.load(corpus_manifest.DEFAULT.with_suffix(".lock.csv"), locked=True).get(row["source"])
    if clip is None:
        raise ValueError(f"{row['stream_id']}: no clip {row['source']} in the corpus")
    source = corpus.clip_path(clip, root)
    if not source.exists():
        raise ValueError(f"run corpus.py sync --clip {row['source']} first")
    encoder, *options = shlex.split(row["recipe"])
    raw = folder / "input.yuv"
    size = f"{row['width']}x{row['height']}"
    out = folder / "stream.264"
    if encoder == "wmedia":
        if wmedia is None:
            raise ValueError(f"{row['stream_id']}: pass --wmedia with the command line tool built from {options[0]}")
        length = int(row["frames"]) * int(row["width"]) * int(row["height"]) * 3 // 2
        with source.open("rb") as file, raw.open("wb") as cut:
            while length:
                block = file.read(min(length, 1 << 24))
                if not block:
                    raise ValueError(f"{row['stream_id']}: the clip is too short")
                cut.write(block)
                length -= len(block)
        cmd = [wmedia, "--raw", f"{size}@{row['fps']}", *options[1:], raw, "-o", out]
    else:
        cmd = ["ffmpeg", "-v", "error", "-nostdin", "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", size,
               "-r", row["fps"], "-i", source, "-frames:v", row["frames"], *options, "-f", "h264", out]
    subprocess.run(list(map(str, cmd)), check=True, stdout=subprocess.DEVNULL)
    return out


def build(row, folder, root, wmedia, *, pictures=False):
    """Return the stream and, on request, the SHA-256 of its decoded pictures."""
    if row["set"] == "conformance":
        names = row["recipe"].split("|")
        stream, *rest = unpack(row, folder, names if pictures else names[:1])
        return stream, corpus.digest(rest[0]) if rest else ""
    stream = encode(row, folder, root, wmedia)
    if not pictures:
        return stream, ""
    cmd = ["ffmpeg", "-v", "error", "-xerror", "-nostdin", "-i", stream, "-fps_mode", "passthrough",
           "-f", "rawvideo", "-"]
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        sha = hashlib.file_digest(proc.stdout, "sha256").hexdigest()
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, cmd)
    return stream, sha


def sync(row, root, wmedia):
    out = stream_path(row, root)
    if out.exists():
        corpus.digest(out, row["stream_sha256"])
        return "ready"
    out.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=out.parent) as tmp:
        stream, _ = build(row, Path(tmp), root, wmedia)
        if corpus.digest(stream) != row["stream_sha256"]:
            raise ValueError(f"{row['stream_id']}: this machine makes a different stream. "
                             "Another encoder version or GPU is the usual reason. Copy the file from a cache that has it")
        stream.rename(out)
    return "added"


def lock(row, root, wmedia):
    """Make the stream anew and record what it is."""
    folder = root / "streams"
    folder.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=folder) as tmp:
        stream, pixels = build(row, Path(tmp), root, wmedia, pictures=True)
        row |= {"stream_sha256": corpus.digest(stream), "pixel_sha256": pixels}
        stream.replace(stream_path(row, root))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "sync", "lock"),
                        help="check the table, prepare the streams, or record new ones in the table")
    parser.add_argument("csv", nargs="?", type=Path, default=DEFAULT)
    parser.add_argument("--wmedia", type=Path, help="wmedia command line tool, only to make its own streams")
    add_selection(parser)
    args = parser.parse_args()
    failed = 0
    try:
        rows = load(args.csv, complete=args.action != "lock")
        chosen = select(rows, args)
        if args.action == "check":
            print(len(chosen), "streams")
            return
        root = args.root.expanduser()
        for name, row in chosen.items():
            try:
                if args.action == "sync":
                    print(name, sync(row, root, args.wmedia), flush=True)
                else:
                    lock(row, root, args.wmedia)
                    write(args.csv, rows)
                    print(name, "locked", flush=True)
            except (OSError, ValueError, subprocess.CalledProcessError, zipfile.BadZipFile) as e:
                print(f"{name}: {e}", file=sys.stderr, flush=True)
                failed += 1
    except (OSError, ValueError) as e:
        sys.exit(str(e))
    if failed:
        sys.exit(f"{failed} of {len(chosen)} streams failed")


if __name__ == "__main__":
    main()
