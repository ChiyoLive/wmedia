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

import encode
import ogg
from record_fixtures import archive, native_identity, version

NOISE = dict(zip(encode.NOISE, (-1.5, -2., -3., 0.5, -4., -5.), strict=True))


class EncodeTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)
        self.args = SimpleNamespace(bin="wmedia_bench", ear="audio_quality", encoder="aac", format="aac", bitrate=[128_000], jobs=1,
                                    reference="ffmpeg", channels=2, backend="software",
                                    rounds=3, save=False, input=None, split=None, machine="cpu", csv=None, results=self.folder / "results.csv")

    def fake(self, stderr="", more=1024, delay=1024):
        """Stand in for the encoder, FFmpeg and the ear model. `more` samples come out than went in."""
        def run(*args):
            path = args[-1]
            if args[0] != "audio_quality" and isinstance(path, Path):
                if path.suffix == ".opus":
                    # Eight packets of 2000 bytes.
                    packets = [b"\xfc" + bytes(1999)] * 8
                    vector = b"".join(b"\0\0\x07\xd0" + bytes(4) + p for p in packets)
                    path.write_bytes(vector if args[0] == "wmedia_bench" else ogg.write(packets))
                else:
                    path.write_bytes(bytes(16_000 if path.suffix == ".aac" else (encode.RATE + more) * encode.FRAME))
            return subprocess.CompletedProcess(args, 0, f"header\nC:/a,b/x.f32,{delay},-1.5,-2,-3,0.5,-4,-5\n", stderr)
        return patch.object(encode, "run", run)

    def clip(self, name="clip"):
        path = self.folder / f"{name}.source"
        path.write_bytes(bytes(encode.RATE * encode.FRAME))
        return encode.Input(name, "1", path)

    def record(self, commit, clip="clip", bitrate="128000", **change):
        base = {"schema": "1", "date": commit, "commit": commit, "machine": "cpu", "version": "v", "input_id": clip,
                "input_sha256": "1", "bitrate": bitrate, "rounds": "1"}
        archive(encode.RECORDS, self.args.results, [
            base | {"encoder": side, "metric": metric, "unit": encode.UNITS[metric], "value": str(value)} for side in encode.SIDES
            for metric, value in ({"kbps": 128} | NOISE | (change if side == "wmedia" else {})).items()])

    def report(self):
        with redirect_stdout(StringIO()) as out:
            return encode.report(self.args), out.getvalue()

    def test_named_input_needs_no_other_audio_files(self):
        self.args.file, self.args.manifest, self.args.root = None, encode.selection.DEFAULT, self.folder
        self.args.input = ["bunny-sound"]
        with patch.object(encode.selection, "checked_path", return_value=self.folder / "demo") as found:
            self.assertEqual([i.name for i in encode.inputs(self.args, self.folder)], self.args.input)
            found.assert_called_once()
            self.assertEqual(found.call_args.args[0]["clip_id"], "bunny-sound")
        self.args.input = ["tears-sound"]
        with self.assertRaisesRegex(ValueError, "outside selected split"):
            encode.inputs(self.args, self.folder)

    def test_synthetic_clip_is_repeatable_stereo_within_range(self):
        a, b = self.folder / "a.f32", self.folder / "b.f32"
        encode.synthetic(a)
        encode.synthetic(b)
        self.assertEqual(a.read_bytes(), b.read_bytes())
        samples = array.array("f", a.read_bytes())
        self.assertEqual(len(samples), encode.RATE * 12 * 2)
        self.assertLessEqual(max(map(abs, samples)), 1)
        self.assertFalse(any(samples[:4000]), "the first click must follow silence")
        self.assertNotEqual(samples[::2], samples[1::2])

    def test_check_finds_warnings_and_wrong_lengths(self):
        for options, text in (({}, ""), ({"more": 2047}, ""), ({"stderr": "invalid band type"}, "not decode cleanly"),
                              ({"more": 1023}, "-1 samples"), ({"more": 2048}, "1024 samples")):
            with self.subTest(options), self.fake(**options), redirect_stdout(StringIO()) as out:
                self.assertEqual(encode.check(self.args, [self.clip()], self.folder), not text)
                self.assertIn(text, out.getvalue())

    def test_rate_and_noise_columns_survive_commas_in_paths(self):
        with self.fake():
            values = encode.noise(self.args, "wmedia", self.clip(), 128_000, self.folder)
        self.assertEqual({k: values[k] for k in NOISE}, NOISE)
        self.assertAlmostEqual(values["kbps"], 128)
        with self.fake(delay=1000), self.assertRaisesRegex(ValueError, "1000 samples late"):
            encode.noise(self.args, "wmedia", self.clip(), 128_000, self.folder)

    def test_opus_counts_packets_and_has_its_own_length(self):
        self.args.format, self.args.encoder = "opus", "libopus"
        for more, good in ((120, True), (1079, True), (1080, False), (119, False)):
            with self.subTest(more), self.fake(more=more), redirect_stdout(StringIO()):
                self.assertEqual(encode.check(self.args, [self.clip()], self.folder), good)
        with self.fake(delay=120):
            for side in encode.SIDES:
                values = encode.noise(self.args, side, self.clip(), 128_000, self.folder)
                self.assertAlmostEqual(values["kbps"], 128)
        self.assertEqual(encode.lengths(self.args, 110), [3])

    def test_reports_keep_formats_apart(self):
        self.args.format, self.args.bitrate = "opus", None
        # The archive has no format and is AAC.
        self.record("1")
        self.assertRaises(ValueError, encode.report, self.args)
        self.args.format = "aac"
        self.assertTrue(self.report()[0])

    def test_the_encoder_of_windows_has_its_own_history(self):
        self.args.bitrate, self.args.backend = None, "mf"
        self.record("1")
        self.assertRaises(ValueError, encode.report, self.args)
        row = {"machine": "cpu", "metric": "kbps", "value": "128", "encoder": "wmedia", "input_id": "clip",
               "bitrate": "128000"}
        for protocol, shown in (("aac/aac_mf/stereo/48000/x5", True), ("aac/aac/stereo/48000/x5", False)):
            with (patch.object(encode.RECORDS, "read", return_value=[row | {"protocol": protocol}]),
                  patch.object(encode.RECORDS, "report", return_value=True) as report):
                if shown:
                    self.assertTrue(self.report()[0])
                else:
                    self.assertRaises(ValueError, encode.report, self.args)
                self.assertEqual(report.called, shown)
        self.assertIn("--backend mf", " ".join(map(str, encode.ours(self.args, "a", 1))))

    def test_speed_leaves_out_the_start(self):
        def run(_, __, seconds):
            # Two seconds to start, then 50 times real time.
            return {"realtime": seconds / (2 + seconds / 50), "cpu": (2000 + 20 * seconds) / seconds, "memory": 9}
        with (patch.object(encode, "SIDES", {"wmedia": run, "ffmpeg": run}), patch.object(encode, "inputs", lambda *_: [self.clip()]),
              patch.object(encode, "check", return_value=True) as check,
              patch.object(encode.records, "versions", return_value=version("a", "b")),
              patch.object(encode.process, "machine", return_value="cpu"),
              patch.object(encode.cpu_load, "host", lambda: None), patch.object(encode.cpu_load, "alone", lambda _, r: r()),
              redirect_stdout(StringIO()) as out):
            encode.speed(self.args, self.folder)
            self.assertIn("| clip | 128 | 50 / 50 | 100% | 20.0 / 20.0 | 9 / 9 |", out.getvalue())
            check.return_value = False
            self.assertRaises(ValueError, encode.speed, self.args, self.folder)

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

    def test_direct_speed_keeps_payload_separate_from_quality_and_ffmpeg(self):
        args = self.args
        args.format, args.encoder, args.reference = "opus", "libopus", "libopus"
        args.identity, args.save = "libopus 1@hash/helper=test", True
        values = {"realtime": 100., "cpu": 10., "memory": 20., "kbps": 96.4}
        with (patch.object(encode, "inputs", lambda *_: [self.clip()]),
              patch.object(encode, "check", return_value=True),
              patch.object(encode.opus_reference, "prepare", return_value=version() | {"libopus": "libopus 1"}),
              patch.object(encode.opus_reference, "encode", return_value=values) as control,
              patch.object(encode, "run_wmedia", return_value=values),
              patch.object(encode, "LONG", 1), patch.object(encode.process, "machine", return_value="cpu"),
              patch.object(encode.cpu_load, "host"), patch.object(encode.cpu_load, "alone", lambda _, r: r()),
              redirect_stdout(StringIO())):
            encode.speed(args, self.folder)
            self.assertEqual(control.call_count, args.rounds)
        ok, text = self.report()
        self.assertTrue(ok)
        self.assertIn("direct libopus", text)
        self.assertIn("96.40 / 96.40", text)
        self.assertNotIn("Noise-to-mask", text)
        args.reference = "ffmpeg"
        with self.assertRaisesRegex(ValueError, "no matching records"):
            self.report()

    def test_dual_speed_separates_inputs_and_does_not_treat_payload_as_quality(self):
        args = self.args
        args.format, args.encoder, args.reference = "opus", "libopus", "both"
        args.identity, args.save, args.require_target = native_identity("libopus 1"), True, True
        args.bitrate = [96000]
        command = encode.theirs(args, Path("audio"), 96000)
        for key, value in (("-application", "lowdelay"), ("-vbr", "constrained"), ("-frame_duration", 20),
                           ("-compression_level", 10)):
            self.assertEqual(command[command.index(key) + 1], value)
        values = {"realtime": 100., "cpu": 10., "memory": 20., "kbps": 96.4}
        with (patch.object(encode, "inputs", return_value=[self.clip("one"), self.clip("two")]),
              patch.object(encode, "check", return_value=True),
              patch.object(encode.opus_reference, "prepare", return_value=version() | {"libopus": "libopus 1"}),
              patch.object(encode.opus_reference, "encode", return_value=values),
              patch.object(encode, "SIDES", {"ffmpeg": lambda *_: values}),
              patch.object(encode, "run_wmedia", return_value=values) as candidate,
              patch.object(encode, "LONG", 1), patch.object(encode.process, "machine", return_value="cpu"),
              patch.object(encode.cpu_load, "host"), patch.object(encode.cpu_load, "alone", lambda _, r: r()),
              redirect_stdout(StringIO())):
            self.assertTrue(encode.speed(args, self.folder))
            self.assertEqual(candidate.call_count, 2 * args.rounds)
        ok, text = self.report()
        self.assertTrue(ok)
        self.assertIn("2 of 2 points reached", text)
        self.assertNotIn("Noise-to-mask", text)
        self.assertNotIn("one+two", text)
        self.assertIn("96.40 / 96.40 / 96.40", text)

    def test_table_keeps_encoders_and_targets_apart(self):
        self.record("1", "a", typical=-4)
        self.record("1", "b", typical=-8)
        self.record("1", "a", "96000", typical=-1)
        text = encode.noise_table(encode.RECORDS.read(self.args.results))
        self.assertIn("| 128 | wmedia | 128.0 | -1.50 | -6.00 | -3.00 | 0.5% |", text)
        self.assertIn("| 96 | wmedia | 128.0 | -1.50 | -1.00 |", text)
        self.assertIn("| a | -1.0 / -2.0 | -4.0 / -2.0 |\n| b | – | -8.0 / -2.0 |", text)

    @unittest.skipUnless(shutil.which("ffmpeg") and encode.process.binary("wmedia_bench").exists()
                         and encode.process.binary("examples/audio_quality").exists(), "requires FFmpeg and a release build")
    def test_more_bits_leave_less_noise(self):
        self.args.bin, self.args.ear = encode.process.binary("wmedia_bench"), encode.process.binary("examples/audio_quality")
        path = self.folder / "synthetic.f32"
        encode.synthetic(path)
        clip = encode.Input("synthetic", "1", path)
        low, high = (encode.noise(self.args, "wmedia", clip, rate, self.folder) for rate in (64_000, 192_000))
        self.assertLess(low["kbps"], high["kbps"])
        self.assertLess(high["total"], low["total"] - 3)


if __name__ == "__main__":
    unittest.main()
