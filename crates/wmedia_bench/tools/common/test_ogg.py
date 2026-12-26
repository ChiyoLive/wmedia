from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
import unittest

import ogg


class OggTests(unittest.TestCase):
    def test_packets_survive_both_files(self):
        packets = [b"\xfc" + bytes([n % 256]) * size for n, size in enumerate((1, 254, 255, 509, 1275, 3) * 60)]
        data = ogg.write(packets)
        self.assertEqual(ogg.read(data), packets)
        # 360 packets of 20 ms, counted in the last page.
        last = data[data.rindex(b"OggS"):]
        self.assertEqual((last[5], int.from_bytes(last[6:14], "little")), (4, 360 * 960))
        vector = b"".join(len(p).to_bytes(4) + b"abcd" + p for p in packets)
        self.assertEqual(ogg.read_vector(vector), packets)
        for wrong in (vector[:-1], bytes(8)):
            self.assertRaises(ValueError, ogg.read_vector, wrong)
        for wrong in (b"RIFF" + data, ogg.write([])[:40]):
            self.assertRaises(ValueError, ogg.read, wrong)

    def test_checksum_and_length(self):
        # The check value of this CRC without its final inversion.
        self.assertEqual(ogg.checksum(b"123456789"), 0x89A1897F)
        for packet, samples in ((b"\x18", 2880), (b"\x7d", 1920), (b"\x80", 120), (b"\x83\x30", 5760), (b"\xfc", 960)):
            self.assertEqual(ogg.samples(packet), samples)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_ffmpeg_reads_and_writes_the_same_packets(self):
        with TemporaryDirectory() as folder:
            source, copy = Path(folder) / "a.ogg", Path(folder) / "b.ogg"
            subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "sine=duration=2", "-c:a", "libopus", source],
                           check=True)
            packets = ogg.read(source.read_bytes())
            copy.write_bytes(ogg.write(packets, channels=1))
            done = subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-i", copy, "-f", "s16le", "-"], check=True,
                                  capture_output=True)
            self.assertEqual(done.stderr, b"")
            self.assertEqual(len(done.stdout), 2 * sum(map(ogg.samples, packets)))


if __name__ == "__main__":
    unittest.main()
