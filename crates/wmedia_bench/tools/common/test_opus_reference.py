import argparse
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import opus_reference as control
import process


class OpusReferenceTests(unittest.TestCase):
    def args(self, *options, action="speed", form="opus"):
        parser = argparse.ArgumentParser()
        parser.set_defaults(format=form, action=action, rounds=3)
        control.options(parser, form, decode=True)
        args = parser.parse_args(options)
        control.validate(args)
        return args

    def test_both_is_default_only_for_opus_speed_and_report(self):
        self.assertEqual(self.args().reference, "both")
        self.assertEqual(self.args(action="report").reference, "both")
        self.assertEqual(self.args(action="check").reference, "ffmpeg")
        self.assertEqual(self.args("--channels", "1").channels, 1)
        self.assertEqual(self.args(form="aac").reference, "ffmpeg")
        args = self.args("--reference", "ffmpeg")
        self.assertEqual(control.protocol(args, "libopus", "stereo", 48000, 10), "opus/libopus/stereo/48000/x10")
        for options in (("--reference", "ffmpeg", "--channels", "1"), ("--reference", "ffmpeg", "--libopus", "x")):
            self.assertRaises(ValueError, self.args, *options)
        self.assertRaises(ValueError, self.args, "--libopus", "x", action="report")
        self.assertRaises(ValueError, self.args, "--libopus", "x")
        self.assertRaises(ValueError, self.args, "--reference", "libopus", action="quality")

    def test_wrong_counts_and_invalid_time_fail(self):
        result = dict(samples=48000, packets=51, bytes=12000, codec_seconds=0.01)
        self.assertEqual(control.metrics(result, 1, 0.02, 5, encode=True),
                         dict(realtime=100., kbps=96., cpu=20., memory=5))
        for change in (dict(samples=1), dict(packets=50), dict(bytes=0), dict(codec_seconds=0), dict(codec_seconds="nan")):
            self.assertRaises(ValueError, control.metrics, result | change, 1, 0.02, 5, encode=True)

    def test_metadata_needs_no_ffmpeg_and_pins_both_files(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "examples").mkdir()
            helper = root / "examples" / process.binary("opus_reference").name
            helper.write_bytes(b"control")
            library = root / "library"
            library.write_bytes(b"library")
            args = self.args("--reference", "libopus", "--libopus", str(library))
            args.bin, args.save = root / "driver", False
            args.bin.write_bytes(b"driver")
            with (patch.object(control.records, "output", side_effect=["", "abc", "build", "libopus 1.5"]),
                  patch.object(control.records.shutil, "which", side_effect=AssertionError)):
                version = control.prepare(args)
            self.assertEqual(version["ffmpeg"], "unused")
            self.assertEqual(version["libopus"], "libopus 1.5")
            for path in (library, helper):
                self.assertIn(control.corpus.digest(path), args.identity)
            library.unlink()
            self.assertRaisesRegex(ValueError, "cannot find libopus", control.prepare, args)

    def test_native_drain_range_and_reset(self):
        helper = process.binary("examples/opus_reference")
        driver = process.binary()
        if not (helper.exists() and driver.exists()):
            self.skipTest("requires release helper and driver")
        try:
            library, _, _ = control.references.resolve("libopus")
        except ValueError:
            self.skipTest("requires local libopus")
        with tempfile.TemporaryDirectory() as tmp:
            pcm, vector = Path(tmp) / "pcm", Path(tmp) / "packets"
            args = SimpleNamespace(control=[helper, library], bitrate=[96000])
            # One frame plus one sample needs two packets, including the lookahead.
            pcm.write_bytes(bytes(961 * 8))
            self.assertGreater(control.encode(args, pcm, 961 / 48000)["kbps"], 0)
            subprocess.run([driver, "enc", "opus", "run", pcm, "--bitrate", "96000", "--output", vector],
                           capture_output=True, check=True)
            for args.channels in (1, 2):
                self.assertGreater(control.decode(args, vector, 2, 3840 / 48000)["realtime"], 0)
            raw = bytearray(vector.read_bytes())
            raw[7] ^= 1
            vector.write_bytes(raw)
            with self.assertRaisesRegex(ValueError, "wrong final range"):
                control.decode(args, vector, 1, 1920 / 48000)


if __name__ == "__main__":
    unittest.main()
