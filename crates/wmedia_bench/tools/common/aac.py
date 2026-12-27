"""AAC access units of MP4 files, in the files of our decoder tests and in Matroska, which FFmpeg reads.

See ISO/IEC 14496-12 for MP4, 14496-1 for the descriptors and 14496-3 for the rest.
"""
import struct
import wave

# Samples per channel of an access unit, before the high band of HE-AAC doubles them.
FRAME = 1024
# Bytes of a sample in the right outputs.
SAMPLE = 3
RATES = (96_000, 88_200, 64_000, 48_000, 44_100, 32_000, 24_000, 22_050, 16_000, 12_000, 11_025, 8_000, 7_350)


def pack(parts):
    """The AudioSpecificConfig and the access units, each behind its length."""
    return b"".join(struct.pack(">I", len(part)) + part for part in parts)


def unpack(data):
    found, at = [], 0
    while at < len(data):
        length, = struct.unpack_from(">I", data, at)
        found.append(data[at + 4:at + 4 + length])
        if len(found[-1]) != length:
            raise ValueError("incomplete packet")
        at += 4 + length
    if not found:
        raise ValueError("no AudioSpecificConfig")
    return found


def boxes(data):
    """The boxes in a box as (type, contents)."""
    at = 0
    while at + 8 <= len(data):
        size, kind = struct.unpack_from(">I4s", data, at)
        head = 8
        if size == 1:
            size, head = struct.unpack_from(">Q", data, at + 8)[0], 16
        size = size or len(data) - at
        if size < head or at + size > len(data):
            raise ValueError("damaged box")
        yield kind, data[at + head:at + size]
        at += size


def child(data, *path):
    for kind in path:
        data = next((contents for name, contents in boxes(data) if name == kind), None)
        if data is None:
            raise ValueError(f"no {kind.decode()} box")
    return data


def movie(file):
    """The contents of the moov box, without reading the media."""
    file.seek(0, 2)
    end, at = file.tell(), 0
    while at + 8 <= end:
        file.seek(at)
        head = file.read(16)
        size, kind = struct.unpack_from(">I4s", head)
        length = 8
        if size == 1:
            size, length = struct.unpack_from(">Q", head, 8)[0], 16
        size = size or end - at
        if size < length:
            raise ValueError("damaged box")
        if kind == b"moov":
            file.seek(at + length)
            return file.read(size - length)
        at += size
    raise ValueError("no moov box")


def config(entry):
    """The AudioSpecificConfig of an mp4a sample entry."""
    # 28 bytes of the entry come before its boxes.
    data = child(entry[28:], b"esds")[4:]
    while data:
        tag, at, size = data[0], 1, 0
        while True:
            size = size << 7 | data[at] & 127
            at += 1
            if data[at - 1] < 128:
                break
        if tag == 5:
            return data[at:at + size]
        # The first contains the second, and that the third.
        data = data[at + {3: 3, 4: 13}.get(tag, size):]
    raise ValueError("no AudioSpecificConfig")


def table(box, layout, skip=4):
    count, = struct.unpack_from(">I", box, skip)
    return list(struct.iter_unpack(layout, box[skip + 4:skip + 4 + count * struct.calcsize(layout)]))


def read_mp4(file, start_ms=0, count=None):
    """The AudioSpecificConfig and the access units from the one at this time. Edit lists do not count."""
    track = next((box for kind, box in boxes(movie(file))
                  if kind == b"trak" and child(box, b"mdia", b"hdlr")[8:12] == b"soun"), None)
    if track is None:
        raise ValueError("no sound track")
    media = child(track, b"mdia")
    tables = child(media, b"minf", b"stbl")
    entry = child(child(tables, b"stsd")[8:], b"mp4a")
    header = child(media, b"mdhd")
    timescale, = struct.unpack_from(">I", header, 20 if header[0] else 12)
    sizes = child(tables, b"stsz")
    same, total = struct.unpack_from(">II", sizes, 4)
    sizes = [same] * total if same else [size for size, in table(sizes, ">I", 8)]
    # The last unit may be shorter.
    delta = table(child(tables, b"stts"), ">II")[0][1]
    first = start_ms * timescale // (1000 * delta)
    stop = total if count is None else first + count
    if not first < stop <= total:
        raise ValueError(f"only {total} access units")
    large = any(kind == b"co64" for kind, _ in boxes(tables))
    offsets = [offset for offset, in table(child(tables, b"co64" if large else b"stco"), ">Q" if large else ">I")]
    runs = table(child(tables, b"stsc"), ">III")
    units, index = [], 0
    for chunk, offset in enumerate(offsets, 1):
        while len(runs) > 1 and runs[1][0] <= chunk:
            runs.pop(0)
        for size in sizes[index:index + runs[0][1]]:
            if first <= index < stop:
                file.seek(offset)
                units.append(file.read(size))
                if len(units[-1]) != size:
                    raise ValueError("incomplete access unit")
            offset += size
            index += 1
    if len(units) != stop - first:
        raise ValueError("incomplete tables")
    return [config(entry), *units]


def join(files, out):
    """Write the channels of WAVE files with 24 bits as one file without a header."""
    sounds = []
    for file in files:
        with wave.open(str(file)) as sound:
            if sound.getsampwidth() != SAMPLE:
                raise ValueError("the right output does not have 24 bits")
            sounds.append((sound.getnchannels(), sound.getnframes(), sound.readframes(sound.getnframes())))
    lengths = {length for _, length, _ in sounds}
    if len(lengths) != 1 or not max(lengths):
        raise ValueError("the right outputs are not equally long")
    stride = SAMPLE * sum(channels for channels, _, _ in sounds)
    joined, at = bytearray(max(lengths) * stride), 0
    for channels, _, data in sounds:
        for byte in range(SAMPLE * channels):
            joined[at::stride] = data[byte::SAMPLE * channels]
            at += 1
    out.write_bytes(joined)


def length(file):
    """Samples per channel of a WAVE file."""
    with wave.open(str(file)) as sound:
        return sound.getnframes()


def element(name, contents):
    if isinstance(contents, int):
        contents = contents.to_bytes(4)
    return bytes.fromhex(name) + (1 << 56 | len(contents)).to_bytes(8) + contents


def matroska(parts, count=1):
    """A file for FFmpeg with the access units so many times. Unlike ADTS it can tell of any format. See RFC 9559."""
    head = int.from_bytes(parts[0][:4].ljust(4, b"\0"))
    # The rate of the low band.
    rate = RATES[head >> 23 & 15]
    audio = element("B5", struct.pack(">d", rate)) + element("9F", 2)
    track = (element("D7", 1) + element("73C5", 1) + element("83", 2) + element("86", b"A_AAC")
             + element("63A2", parts[0]) + element("E1", audio))
    out = [element("1549A966", element("2AD7B1", 1_000_000) + element("4D80", b"bench") + element("5741", b"bench")),
           element("1654AE6B", element("AE", track))]
    units = parts[1:] * count
    # A block has 16 bits for its distance from the start of the cluster in milliseconds.
    for first in range(0, len(units), 100):
        start = first * FRAME * 1000 // rate
        blocks = [element("A3", struct.pack(">BhB", 0x81, i * FRAME * 1000 // rate - start, 0x80) + unit)
                  for i, unit in enumerate(units[first:first + 100], first)]
        out.append(element("1F43B675", element("E7", start) + b"".join(blocks)))
    kind = element("4286", 1) + element("42F7", 1) + element("4282", b"matroska") + element("4287", 4) + element("4285", 2)
    return element("1A45DFA3", kind) + element("18538067", b"".join(out))
