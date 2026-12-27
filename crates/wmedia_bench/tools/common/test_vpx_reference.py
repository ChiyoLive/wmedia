"""Exercise the locked helper on small IVF streams when both reference executables are installed."""
import hashlib
from pathlib import Path
import shutil
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import references
import vpx_reference as control


class VpxReferenceTests(unittest.TestCase):
    def test_both_the_frame_count_and_time_are_required(self):
        args = SimpleNamespace(control="helper")
        row = {"codec": "vp9", "stream_id": "sample", "frames": "3"}
        for frames, seconds in ((2, 1), (3, 0), (3, -1), (3, "nan"), (3, "inf")):
            def fake(cmd, log):
                self.assertEqual(cmd, ["helper", "run", "vp9", "file", "4"])
                log.write(f"frames={frames}\nseconds={seconds}\n")
                return 1, 2, 3
            with patch.object(control.process, "timed", fake):
                self.assertRaisesRegex(ValueError, "invalid", control.measure, args, row, "file", 4)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_visible_planes_threads_and_malformed_ivf(self):
        try:
            helper, _, _ = references.resolve("libvpx")
        except ValueError:
            self.skipTest("run bench.py references sync libvpx for the native integration test")
        args = SimpleNamespace(control=helper, reference="both")
        with tempfile.TemporaryDirectory() as folder:
            path = Path(folder) / "sample.ivf"
            for codec, encoder, depth in (("vp8", "libvpx", 8), ("vp9", "libvpx-vp9", 8), ("vp9", "libvpx-vp9", 10)):
                with self.subTest(codec=codec, depth=depth):
                    fmt = "yuv420p" if depth == 8 else "yuv420p10le"
                    subprocess.run(["ffmpeg", "-v", "error", "-y", "-nostdin", "-f", "lavfi", "-i",
                                    f"testsrc2=size=98x54:rate=10,format={fmt}", "-frames:v", "3",
                                    "-c:v", encoder, "-threads", "1", "-b:v", "120k", path], check=True)
                    output = subprocess.check_output(["ffmpeg", "-v", "error", "-nostdin", "-c:v", codec, "-i", path,
                                                      "-f", "rawvideo", "-"])
                    row = {"stream_id": "sample", "codec": codec, "frames": "3",
                           "output_sha256": hashlib.sha256(output).hexdigest()}
                    for threads in (1, 4):
                        control.check(args, row, path, threads)
                        self.assertGreater(control.measure(args, row, path, threads)["fps"], 0)
                    path.write_bytes(path.read_bytes()[:-1])
                    self.assertRaisesRegex(ValueError, "invalid IVF", control.measure, args, row, path, 1)


if __name__ == "__main__":
    unittest.main()
