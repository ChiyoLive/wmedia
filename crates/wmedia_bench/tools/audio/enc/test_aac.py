import array
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import shutil
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import aac
from record_fixtures import archive, version

NOISE = dict(zip(aac.NOISE, (-1.5, -2., -3., 0.5, -4., -5.), strict=True))


class AacTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.args = SimpleNamespace(bin="wmedia_bench", ear="audio_quality", encoder="aac", bitrate=[128_000], jobs=1,
                                    rounds=3, save=False, input=None, split=None, machine="cpu", csv=None, results=self.folder / "results.csv")

    def fake(self, stderr="", more=1024, delay=1024):
        """Stand in for the encoder, FFmpeg and the ear model. `more` samples come out than went in."""
        def run(*args):
            path = args[-1]
            if args[0] != "audio_quality" and isinstance(path, Path):
                path.write_bytes(bytes(16_000 if path.suffix == ".aac" else (aac.RATE + more) * aac.FRAME))
            return subprocess.CompletedProcess(args, 0, f"header\nC:/a,b/x.f32,{delay},-1.5,-2,-3,0.5,-4,-5\n", stderr)
        return patch.object(aac, "run", run)

    def clip(self, name="clip"):
        path = self.folder / f"{name}.source"
        path.write_bytes(bytes(aac.RATE * aac.FRAME))
        return aac.Input(name, "1", path)

    def record(self, commit, clip="clip", bitrate="128000", **change):
        base = {"schema": "1", "date": commit, "commit": commit, "machine": "cpu", "version": "v", "input_id": clip,
                "input_sha256": "1", "bitrate": bitrate, "rounds": "1"}
        archive(aac.RECORDS, self.args.results, [
            base | {"encoder": side, "metric": metric, "unit": aac.UNITS[metric], "value": str(value)} for side in aac.SIDES
            for metric, value in ({"kbps": 128} | NOISE | (change if side == "wmedia" else {})).items()])

    def report(self):
        with redirect_stdout(StringIO()) as out:
            return aac.report(self.args), out.getvalue()

    def test_named_input_needs_no_other_audio_files(self):
        self.args.file, self.args.manifest, self.args.root = None, aac.selection.DEFAULT, self.folder
        self.args.input = ["bunny-sound"]
        with patch.object(aac.selection, "checked_path", return_value=self.folder / "demo") as found:
            self.assertEqual([i.name for i in aac.inputs(self.args, self.folder)], self.args.input)
            found.assert_called_once()
            self.assertEqual(found.call_args.args[0]["clip_id"], "bunny-sound")
        self.args.input = ["tears-sound"]
        with self.assertRaisesRegex(ValueError, "outside selected split"):
            aac.inputs(self.args, self.folder)

    def test_synthetic_clip_is_repeatable_stereo_within_range(self):
        a, b = self.folder / "a.f32", self.folder / "b.f32"
        aac.synthetic(a)
        aac.synthetic(b)
        self.assertEqual(a.read_bytes(), b.read_bytes())
        samples = array.array("f", a.read_bytes())
        self.assertEqual(len(samples), aac.RATE * 12 * 2)
        self.assertLessEqual(max(map(abs, samples)), 1)
        self.assertFalse(any(samples[:4000]), "the first click must follow silence")
        self.assertNotEqual(samples[::2], samples[1::2])

    def test_check_finds_warnings_and_wrong_lengths(self):
        for options, text in (({}, ""), ({"more": 2047}, ""), ({"stderr": "invalid band type"}, "not decode cleanly"),
                              ({"more": 1023}, "-1 samples"), ({"more": 2048}, "1024 samples")):
            with self.subTest(options), self.fake(**options), redirect_stdout(StringIO()) as out:
                self.assertEqual(aac.check(self.args, [self.clip()], self.folder), not text)
                self.assertIn(text, out.getvalue())

    def test_rate_and_noise_columns_survive_commas_in_paths(self):
        with self.fake():
            values = aac.noise(self.args, "wmedia", self.clip(), 128_000, self.folder)
        self.assertEqual({k: values[k] for k in NOISE}, NOISE)
        self.assertAlmostEqual(values["kbps"], 128)
        with self.fake(delay=1000), self.assertRaisesRegex(ValueError, "1000 samples late"):
            aac.noise(self.args, "wmedia", self.clip(), 128_000, self.folder)

    def test_speed_leaves_out_the_start(self):
        def run(_, __, seconds):
            # Two seconds to start, then 50 times real time.
            return {"realtime": seconds / (2 + seconds / 50), "cpu": (2000 + 20 * seconds) / seconds, "memory": 9}
        with (patch.object(aac, "SIDES", {"wmedia": run, "ffmpeg": run}), patch.object(aac, "inputs", lambda *_: [self.clip()]),
              patch.object(aac, "check", return_value=True) as check,
              patch.object(aac.records, "versions", return_value=version("a", "b")),
              patch.object(aac.process, "machine", return_value="cpu"),
              patch.object(aac.cpu_load, "host", lambda: None), patch.object(aac.cpu_load, "alone", lambda _, r: r()),
              redirect_stdout(StringIO()) as out):
            aac.speed(self.args, self.folder)
            self.assertIn("| clip | 128 | 50 / 50 | 100% | 20.0 / 20.0 | 9 / 9 |", out.getvalue())
            check.return_value = False
            self.assertRaises(ValueError, aac.speed, self.args, self.folder)

    def test_report_notices_more_noise(self):
        self.args.bitrate = None
        self.record("1")
        self.assertTrue(self.report()[0])
        self.record("2", typical=-1.9, disturbed=9)
        self.assertTrue(self.report()[0], "a tenth of a decibel is allowed")
        self.record("3", typical=-1.79)
        ok, text = self.report()
        self.assertFalse(ok)
        self.assertIn("clip at 128000: typical rose from -1.9 dB at 2 to -1.79 dB", text)
        self.record("4", bitrate="96000", typical=9)
        self.assertTrue(self.report()[0], "another target says nothing")

    def test_table_keeps_encoders_and_targets_apart(self):
        self.record("1", "a", typical=-4)
        self.record("1", "b", typical=-8)
        self.record("1", "a", "96000", typical=-1)
        text = aac.noise_table(aac.RECORDS.read(self.args.results))
        self.assertIn("| 128 | wmedia | 128.0 | -1.50 | -6.00 | -3.00 | 0.5% |", text)
        self.assertIn("| 96 | wmedia | 128.0 | -1.50 | -1.00 |", text)
        self.assertIn("| a | -1.0 / -2.0 | -4.0 / -2.0 |\n| b | – | -8.0 / -2.0 |", text)

    @unittest.skipUnless(shutil.which("ffmpeg") and aac.process.binary("wmedia_bench").exists()
                         and aac.process.binary("examples/audio_quality").exists(), "requires FFmpeg and a release build")
    def test_more_bits_leave_less_noise(self):
        self.args.bin, self.args.ear = aac.process.binary("wmedia_bench"), aac.process.binary("examples/audio_quality")
        path = self.folder / "synthetic.f32"
        aac.synthetic(path)
        clip = aac.Input("synthetic", "1", path)
        low, high = (aac.noise(self.args, "wmedia", clip, rate, self.folder) for rate in (64_000, 192_000))
        self.assertLess(low["kbps"], high["kbps"])
        self.assertLess(high["total"], low["total"] - 3)


if __name__ == "__main__":
    unittest.main()
