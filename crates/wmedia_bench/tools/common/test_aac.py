from io import BytesIO
from pathlib import Path
import shutil
import struct
import subprocess
from tempfile import TemporaryDirectory
import unittest
import wave

import aac

# AAC-LC, 48 kHz, stereo.
CONFIG = bytes.fromhex("1190")
SILENCE = bytes.fromhex("21004990021900238000")


def box(kind, *contents, large=False):
    data = b"".join(contents)
    if large:
        return struct.pack(">I4sQ", 1, kind, len(data) + 16) + data
    return struct.pack(">I4s", len(data) + 8, kind) + data


def full(kind, *numbers):
    return box(kind, bytes(4), *(struct.pack(">I", n) for n in numbers))


def movie(units, chunks):
    """A file with a picture track, then sound. The media comes first and has these numbers of units in each chunk."""
    head = box(b"ftyp", b"isom")
    start, offsets, at = len(head) + 16, [], 0
    for count in chunks:
        offsets.append(start + sum(map(len, units[:at])))
        at += count
    descriptor = b"\x03\x80\x80\x80" + bytes([18 + len(CONFIG)]) + bytes(3)
    descriptor += b"\x04" + bytes([15 + len(CONFIG)]) + bytes(13) + b"\x05" + bytes([len(CONFIG)]) + CONFIG
    entry = box(b"mp4a", bytes(28), box(b"esds", bytes(4), descriptor))
    tables = box(b"stbl", box(b"stsd", bytes(4), struct.pack(">I", 1), entry), full(b"stts", 1, len(units), aac.FRAME),
                 full(b"stsc", len(chunks), *(n for i, count in enumerate(chunks, 1) for n in (i, count, 1))),
                 full(b"stsz", 0, len(units), *map(len, units)), full(b"stco", len(offsets), *offsets))
    sound = box(b"trak", box(b"mdia", full(b"mdhd", 0, 0, 48_000, 0), box(b"hdlr", bytes(8), b"soun"),
                             box(b"minf", tables)))
    pictures = box(b"trak", box(b"mdia", box(b"hdlr", bytes(8), b"vide")))
    return head + box(b"mdat", *units, large=True) + box(b"moov", pictures, sound)


class AacTests(unittest.TestCase):
    def test_files_have_all_packets(self):
        parts = [CONFIG, b"one", b"", b"three"]
        data = aac.pack(parts)
        self.assertEqual(aac.unpack(data), parts)
        for wrong in (b"", data[:-1]):
            self.assertRaises(ValueError, aac.unpack, wrong)

    def test_mp4_units_are_found_in_their_chunks(self):
        units = [bytes([i]) * (i + 1) for i in range(12)]
        file = movie(units, [5, 5, 2])
        self.assertEqual(aac.read_mp4(BytesIO(file)), [CONFIG, *units])
        # 21 ms for each unit.
        for start, first in ((0, 0), (21, 0), (22, 1), (100, 4), (150, 7)):
            self.assertEqual(aac.read_mp4(BytesIO(file), start, 4), [CONFIG, *units[first:first + 4]])
        for start, count in ((0, 13), (200, 4), (10_000, 1)):
            self.assertRaises(ValueError, aac.read_mp4, BytesIO(file), start, count)
        for wrong in (file[:40], file.replace(b"soun", b"text"), file.replace(b"esds", b"free")):
            self.assertRaises(ValueError, aac.read_mp4, BytesIO(wrong))

    def test_channels_are_joined_in_order(self):
        with TemporaryDirectory() as folder:
            files = [Path(folder) / name for name in ("a", "b", "c")]
            for file, channels, data in ((files[0], 1, b"aaaAAA"), (files[1], 2, b"bbbcccBBBCCC"), (files[2], 1, b"ddd")):
                with wave.open(str(file), "wb") as sound:
                    sound.setnchannels(channels)
                    sound.setsampwidth(3)
                    sound.setframerate(48_000)
                    sound.writeframes(data)
            out = Path(folder) / "out"
            aac.join(files[:2], out)
            self.assertEqual(out.read_bytes(), b"aaabbbcccAAABBBCCC")
            self.assertEqual(aac.length(files[1]), 2)
            self.assertRaises(ValueError, aac.join, files, out)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_ffmpeg_reads_the_matroska_file(self):
        with TemporaryDirectory() as folder:
            file = Path(folder) / "a.mkv"
            file.write_bytes(aac.matroska([CONFIG, *[SILENCE] * 130], 2))
            sound = subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-i", file, "-f", "s16le", "-"], check=True,
                                   stdout=subprocess.PIPE).stdout
            self.assertEqual(sound, bytes(260 * aac.FRAME * 4))


if __name__ == "__main__":
    unittest.main()
