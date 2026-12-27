"""Prepare the encoded streams that decoders are tested with. See datasets/README.md."""
import argparse
import csv
import hashlib
from pathlib import Path, PurePosixPath
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile

import aac
import corpus
from corpus_manifest import source_url
import remote_zip

DEFAULT = Path(__file__).resolve().parents[2] / "datasets/av.dec.csv"
# Written by hand: what a stream is and how anybody gets it.
FIELDS = ("stream_id set codec needs provider source_id format_id license members "
          "start_time_ms frame_count").split()
# Measured by process.
LOCK_FIELDS = [*FIELDS, "frames", "stream_sha256", "output_sha256", "mono_sha256"]
SETS = ("conformance", "speed")
# What FFmpeg calls the form that we store, and the filter that turns packets of a container into it.
CODECS = {"h264": ("h264", "h264_mp4toannexb"), "h265": ("hevc", "hevc_mp4toannexb"),
          # The time of a packet is its number, because some streams have a time twice.
          "vp8": ("ivf", "setts=ts=N"), "vp9": ("ivf", "setts=ts=N"), "av1": ("ivf", "setts=ts=N")}
# Sound decoders may round differently, so the right output is kept too. For Opus there is one for a stereo and one
# for a mono decoder. Both have two channels with 16 bits. The average counts for mono. AAC has one output with all
# channels of the stream and 24 bits.
SOUND = ("opus", "aac")
OPUS_FRAME = 4
ARCHIVES = (".zip", ".tar.gz")
# Far too large to download as a whole, so only the members are. The right outputs are in an archive of their own.
OUTPUTS = {"compressedMp4.zip": "referencesWav.zip"}
# These make the right output. FFmpeg's own decoder for VP9 also returns the lower spatial layers, and that for AV1 needs a GPU.
REFERENCE = {"vp8": ["-c:v", "libvpx"], "vp9": ["-c:v", "libvpx-vp9"], "av1": ["-c:v", "libdav1d"]}
# These have the MD5 of each picture in a file next to the stream.
WITH_MD5 = ("libvpx", "libaom")
SHA = r"[0-9a-f]{64}"
# Parts of a standard that a decoder may lack. It must then say so.
NEEDS = ("", "interlaced", "chroma_format", "bit_depth", "picture_size", "slice_groups", "sp_si")


def check(row):
    """Reject anything that a later step would misread."""
    if None in row or None in row.values():
        raise ValueError("wrong column count")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_.-]*", row["stream_id"]):
        raise ValueError("invalid stream_id")
    for field, allowed in (("set", SETS), ("codec", (*CODECS, *SOUND)), ("needs", NEEDS)):
        if row[field] not in allowed:
            raise ValueError(f"unknown {field} {row[field]!r}")
    if not re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9.-]*", row["license"]):
        raise ValueError("expected license identifier or unknown")
    if source_url(row).endswith(".md5"):
        raise ValueError("checksums belong to their stream")
    if source_url(row).endswith(ARCHIVES) != bool(row["members"]):
        raise ValueError("members name the files in an archive")
    if row["codec"] == "opus" and (row["members"].count("|") != 2 or row["frame_count"]):
        raise ValueError("Opus needs a whole stream and its right outputs for stereo and mono")
    if row["codec"] == "aac" and ("|" in row["members"]) == bool(row["frame_count"]):
        raise ValueError("AAC needs a whole stream and its right output, or a cut")
    if bool(row["start_time_ms"]) != bool(row["frame_count"]):
        raise ValueError("a cut has both start_time_ms and frame_count")
    if row["frame_count"] and not (row["start_time_ms"].isdecimal() and re.fullmatch(r"[1-9][0-9]*", row["frame_count"])):
        raise ValueError("invalid start_time_ms or frame_count")


def check_lock(row):
    for field, pattern in (("frames", r"[1-9][0-9]*"), ("stream_sha256", SHA), ("output_sha256", SHA)):
        # Without a known output a stream can only show that a decoder rejects it.
        if not row[field] and row["needs"] and field != "stream_sha256":
            continue
        # FFmpeg's output is not the same on every computer, so it is made when it is needed.
        if not row[field] and row["codec"] == "aac" and not row["members"] and field == "output_sha256":
            continue
        if not re.fullmatch(pattern, row[field]):
            raise ValueError(f"invalid {field}")
    if not re.fullmatch(SHA if row["codec"] == "opus" else "", row["mono_sha256"]):
        raise ValueError("invalid mono_sha256")


def load(path, *, locked=False):
    rows = {}
    with path.open(newline="", encoding="utf-8") as file:
        reader = csv.DictReader(file, strict=True)
        if reader.fieldnames != (LOCK_FIELDS if locked else FIELDS):
            raise ValueError(f"{path}: unexpected columns")
        for row in reader:
            try:
                check(row)
                if locked:
                    check_lock(row)
                if row["stream_id"] in rows:
                    raise ValueError("duplicate stream_id")
            except ValueError as error:
                raise ValueError(f"{path}:{reader.line_num}: {error}") from error
            rows[row["stream_id"]] = row
    return rows


def pinned(path=DEFAULT):
    """The rows of the lock, if it belongs to the recipe."""
    locked = load(path.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(path), locked, FIELDS)
    return locked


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
    parser.add_argument("--codec", choices=(*CODECS, *SOUND))


def stream_path(row, root):
    return root / "streams" / f"{row['stream_sha256']}.{row['codec']}"


def output_paths(row, root):
    """The right outputs of a sound stream with their SHA-256 by the channels of the decoder.

    An AAC decoder always returns the channels of the stream, which has the key 0.
    """
    hashes, form = {}, "s24"
    if row["codec"] == "opus":
        hashes, form = {2: row["output_sha256"], 1: row["mono_sha256"]}, "s16"
    elif row["codec"] == "aac" and row["output_sha256"]:
        hashes = {0: row["output_sha256"]}
    return {channels: (root / "streams" / f"{sha}.{form}", sha) for channels, sha in hashes.items()}


def unpack(archive, names, folder):
    """Extract files by their base name."""
    found = []
    packed = zipfile.is_zipfile(archive)
    with zipfile.ZipFile(archive) if packed else tarfile.open(archive) as file:
        if packed:
            members = {i.filename.replace("\\", "/"): i for i in file.infolist() if not i.is_dir()}
        else:
            members = {i.name: i for i in file if i.isfile()}
        members = {PurePosixPath(name).name: i for name, i in members.items()}
        for n, name in enumerate(names):
            if name not in members:
                raise ValueError(f"no {name} in the archive")
            found.append(folder / f"member{n}")
            with file.open(members[name]) if packed else file.extractfile(members[name]) as source, \
                    found[-1].open("wb") as out:
                shutil.copyfileobj(source, out, 1 << 20)
    return found


def cut(row, source, out):
    """Copy packets from the last keyframe at or before the start. Nothing is encoded again."""
    remux(row["codec"], source, out, ["-ss", f"{row['start_time_ms']}ms"], ["-frames:v", row["frame_count"]])


def remux(codec, source, out, seek=(), limit=()):
    name, bitstream_filter = CODECS[codec]
    subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-xerror", "-protocol_whitelist", "file",
                    *seek, "-i", source, "-map", "0:v:0", "-c", "copy",
                    *limit, "-bsf:v", bitstream_filter, "-f", name, out], check=True)


def fetch_members(row, root):
    """Download single files of an archive, first the stream."""
    url, found = source_url(row), []
    for name in row["members"].split("|"):
        path = root / "sources" / hashlib.sha256(f"{url}#{name}".encode()).hexdigest() / "source"
        if not path.exists():
            path.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
                remote_zip.extract(url, name, Path(tmp) / "source")
                (Path(tmp) / "source").replace(path)
        found.append(path)
        # All others are right outputs.
        url = source_url(row).replace(row["source_id"], OUTPUTS[row["source_id"]])
    return found


def build_aac(row, folder, root):
    """The access units and, if the source has it, the right output."""
    if row["members"]:
        source, *right = fetch_members(row, root)
    else:
        corpus.fetch(row, root)
        source, right = corpus.source_path(row, root), []
    cut = (int(row["start_time_ms"]), int(row["frame_count"])) if row["frame_count"] else ()
    with source.open("rb") as file:
        parts = aac.read_mp4(file, *cut)
    stream, output = folder / "stream", folder / "output"
    stream.write_bytes(aac.pack(parts))
    if not right:
        return stream,
    aac.join(right, output)
    return stream, output


def name_codec(stream, name):
    """Some IVF files of libvpx name the format of the pictures instead, and FFmpeg refuses them."""
    with stream.open("r+b") as file:
        file.seek(8)
        file.write(name)


def build(row, folder, root):
    """Return the stream and, if the source has them, the right outputs or the MD5 of one or of each picture."""
    if row["codec"] == "aac":
        return build_aac(row, folder, root)
    corpus.fetch(row, root)
    files = [corpus.source_path(row, root)]
    if row["members"]:
        files = unpack(files[0], row["members"].split("|"), folder)
    stream = folder / "stream"
    if row["frame_count"]:
        cut(row, files[0], stream)
    elif row["source_id"].endswith((".webm", ".mkv")):
        # Some streams begin without a keyframe.
        remux(row["codec"], files[0], stream, limit=["-copyinkf"])
    else:
        shutil.copyfile(files[0], stream)
        if row["codec"] == "vp8":
            name_codec(stream, b"VP80")
    if row["provider"] in WITH_MD5:
        md5 = row | {"source_id": row["source_id"] + ".md5"}
        corpus.fetch(md5, root)
        files.append(corpus.source_path(md5, root))
    return stream, *files[1:]


def publish(stream, row, root, output=()):
    path = stream_path(row, root)
    path.parent.mkdir(parents=True, exist_ok=True)
    # Both outputs can be the same file.
    for file, (target, _) in zip(output, output_paths(row, root).values(), strict=True):
        file.replace(target)
    stream.replace(path)


def workspace(root):
    root.mkdir(parents=True, exist_ok=True)
    return tempfile.TemporaryDirectory(dir=root)


def sync(row, root):
    path = stream_path(row, root)
    outputs = output_paths(row, root).values()
    if all(p.exists() for p in (path, *(p for p, _ in outputs))):
        corpus.digest(path, row["stream_sha256"])
        for file, sha in outputs:
            corpus.digest(file, sha)
        return "ready"
    with workspace(root) as tmp:
        stream, *output = build(row, Path(tmp), root)
        corpus.digest(stream, row["stream_sha256"])
        output = output[:len(outputs)]
        for file, (_, sha) in zip(output, outputs, strict=True):
            corpus.digest(file, sha)
        publish(stream, row, root, output)
    return "added"


def in_order(stream, codec, folder):
    """The stream with its first parameter sets sorted by type.

    FFmpeg drops an H.265 picture parameter set that comes before its sequence parameter set.
    """
    if codec != "h265":
        return stream

    def kind(unit):
        return unit[0] >> 1 & 63
    units = [unit for unit in re.split(rb"\x00\x00\x00?\x01", stream.read_bytes()) if unit]
    first = next((i for i, unit in enumerate(units) if kind(unit) not in range(32, 35)), 0)
    units[:first] = sorted(units[:first], key=kind)
    path = folder / "sorted"
    path.write_bytes(b"".join(b"\0\0\0\1" + unit for unit in units))
    return path


def source(stream, codec):
    """How FFmpeg reads the stream."""
    return [*REFERENCE.get(codec, []), "-f", CODECS[codec][0], "-i", stream]


def count(stream, codec):
    """The number of pictures, or nothing if FFmpeg cannot decode them either."""
    if codec in REFERENCE:
        # ffprobe 6 and 7 cannot select a decoder with -c:v. Counting packets
        # or using its default decoder also gives the wrong answer for VP9 SVC.
        done = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-nostats", "-progress", "pipe:1",
                               *source(stream, codec), "-fps_mode", "passthrough", "-f", "null", "-"],
                              stdout=subprocess.PIPE, text=True)
        frames = re.findall(r"^frame=(\d+)$", done.stdout, re.MULTILINE)
        return frames[-1] if not done.returncode and frames and int(frames[-1]) else ""
    text = subprocess.run(["ffprobe", "-v", "error", *source(stream, codec), "-count_frames", "-select_streams", "v:0",
                           "-show_entries", "stream=nb_read_frames", "-of", "csv=p=0"],
                          check=True, stdout=subprocess.PIPE, text=True).stdout
    text = text.strip().strip(",")
    return "" if text == "N/A" else text


def decoding(stream, codec, output):
    return ["ffmpeg", "-v", "error", "-xerror", "-nostdin", *source(stream, codec),
            "-fps_mode", "passthrough", "-noautoscale", "-c:v", "rawvideo", "-f", output, "-"]


def decode(stream, codec):
    """The SHA-256 and the MD5 of what FFmpeg decodes."""
    cmd = decoding(stream, codec, "rawvideo")
    sha, md5 = hashlib.sha256(), hashlib.md5(usedforsecurity=False)
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        while data := proc.stdout.read(1 << 20):
            sha.update(data)
            md5.update(data)
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, cmd)
    return sha.hexdigest(), md5.hexdigest()


def confirmed(stream, codec, file):
    """The SHA-256 of what FFmpeg decodes, after its MD5 has shown that it is right."""
    sha, md5 = decode(stream, codec)
    text = file.read_text(encoding="utf-8", errors="replace")
    if md5 not in re.findall(r"\b[0-9a-f]{32}\b", text.lower()):
        raise ValueError(f"FFmpeg decodes other pictures than the suite: {md5}")
    return sha


def neutral_chroma(stream, codec):
    """What FFmpeg leaves out of pictures without color, but the checksums cover."""
    text = subprocess.run(["ffprobe", "-v", "error", "-f", CODECS[codec][0], "-i", stream,
                           "-select_streams", "v:0", "-show_entries",
                           "stream=width,height,pix_fmt", "-of", "csv=p=0"],
                          check=True, stdout=subprocess.PIPE, text=True).stdout
    width, height, pixel_format = text.strip().split(",")[:3]
    gray = {"gray": b"\x80", "gray10le": (512).to_bytes(2, "little")}.get(pixel_format, b"")
    return gray * (2 * ((int(width) + 1) // 2) * ((int(height) + 1) // 2))


def confirmed_each(stream, codec, file):
    """The same, but the file has one MD5 for each picture."""
    expected = [line.split()[0].lower() for line in file.read_text(encoding="utf-8").splitlines() if line.strip()]
    # The size of a picture can change in the middle of a stream.
    listed = subprocess.run(decoding(stream, codec, "framemd5"), check=True, stdout=subprocess.PIPE, text=True).stdout
    sizes = [int(line.split(",")[4]) for line in listed.splitlines() if not line.startswith("#")]
    chroma = neutral_chroma(stream, codec)
    sha, found = hashlib.sha256(), []
    cmd = decoding(stream, codec, "rawvideo")
    with subprocess.Popen(cmd, stdout=subprocess.PIPE) as proc:
        for size in sizes:
            picture = proc.stdout.read(size) + chroma
            sha.update(picture)
            found.append(hashlib.md5(picture, usedforsecurity=False).hexdigest())
    if proc.returncode:
        raise subprocess.CalledProcessError(proc.returncode, cmd)
    if found != expected:
        raise ValueError("FFmpeg decodes other pictures than the suite")
    return sha.hexdigest()


def process(row, root):
    """Prepare the stream anew and measure it."""
    with workspace(root) as tmp:
        stream, *output = build(row, Path(tmp), root)
        if row["codec"] == "aac":
            if output:
                samples = aac.length(fetch_members(row, root)[1])
            else:
                samples = (len(aac.unpack(stream.read_bytes())) - 1) * aac.FRAME
            locked = {**row, "frames": str(samples), "stream_sha256": corpus.digest(stream),
                      "output_sha256": corpus.digest(output[0]) if output else "", "mono_sha256": ""}
            publish(stream, locked, root, output)
            return locked
        if row["codec"] == "opus":
            size, *other = {file.stat().st_size for file in output}
            if other or not size or size % OPUS_FRAME:
                raise ValueError(f"{row['stream_id']}: the right outputs are not equally long with two channels of 16 bits")
            locked = {**row, "frames": str(size // OPUS_FRAME), "stream_sha256": corpus.digest(stream),
                      "output_sha256": corpus.digest(output[0]), "mono_sha256": corpus.digest(output[1])}
            publish(stream, locked, root, output)
            return locked
        # Only the suite has streams like that, and the others are large.
        readable = in_order(stream, row["codec"], Path(tmp)) if output else stream
        frames = count(readable, row["codec"])
        if row["frame_count"] not in ("", frames):
            raise ValueError(f"{row['stream_id']}: {frames} pictures instead of {row['frame_count']}")
        if row["provider"] in WITH_MD5:
            sha = confirmed_each(stream, row["codec"], output[0])
        elif output and "md5" not in row["members"].lower():
            sha = corpus.digest(output[0])
        elif output:
            # Nothing can be compared if FFmpeg lacks the feature too.
            sha = confirmed(readable, row["codec"], output[0]) if frames else ""
        else:
            # The suite leaves out the pictures of some streams. Another decoder is no proof for them.
            sha = decode(stream, row["codec"])[0] if row["set"] == "speed" else ""
        locked = {**row, "frames": frames, "stream_sha256": corpus.digest(stream), "output_sha256": sha,
                  "mono_sha256": ""}
        publish(stream, locked, root)
    return locked


def write_lock(path, rows, locked):
    # Build beside the destination so replacement is atomic across volumes.
    with tempfile.TemporaryDirectory(dir=path.parent) as tmp:
        candidate = Path(tmp) / path.name
        with candidate.open("w", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, LOCK_FIELDS, lineterminator="\n")
            writer.writeheader()
            writer.writerows(locked[name] for name in rows)
        corpus.check_pair(rows, load(candidate, locked=True), FIELDS)
        candidate.replace(path)


def update(path, rows, selected, root):
    """Measure the selected streams. All others must still match the lock."""
    locked = {}
    if len(selected) != len(rows):
        rest = {k: v for k, v in rows.items() if k not in selected}
        locked = {k: v for k, v in load(path, locked=True).items() if k in rest}
        corpus.check_pair(rest, locked, FIELDS)
    for name, row in selected.items():
        print("processing", name, flush=True)
        locked[name] = process(row, root)
    write_lock(path, rows, locked)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "process", "sync"),
                        help="compare both tables, write the lock, or prepare the locked streams")
    parser.add_argument("csv", nargs="?", type=Path, default=DEFAULT, help="recipe. The lock is next to it")
    add_selection(parser)
    args = parser.parse_args()
    root = args.root.expanduser()
    failed = 0
    try:
        if args.action == "process":
            rows = load(args.csv)
            lock = args.csv.with_suffix(".lock.csv")
            update(lock, rows, select(rows, args), root)
            print("wrote", lock)
            return
        rows = pinned(args.csv)
        chosen = select(rows, args)
        if args.action == "check":
            print(f"{len(rows)} locked streams, {len(chosen)} selected")
            return
        for name, row in chosen.items():
            try:
                print(name, sync(row, root), flush=True)
            except (OSError, ValueError, subprocess.CalledProcessError, zipfile.BadZipFile, tarfile.TarError) as e:
                print(f"{name}: {e}", file=sys.stderr, flush=True)
                failed += 1
    except (OSError, ValueError, csv.Error, subprocess.CalledProcessError, zipfile.BadZipFile, tarfile.TarError) as e:
        sys.exit(str(e))
    if failed:
        sys.exit(f"{failed} of {len(chosen)} streams failed")


if __name__ == "__main__":
    main()
