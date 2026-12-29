from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import decode
from record_fixtures import native_identity, version

PACKET = b"\xfc" + bytes(9)
# Two packets of 20 ms.
VECTOR = (len(PACKET).to_bytes(4) + bytes(4) + PACKET) * 2


class DecodeTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.args = SimpleNamespace(bin="wmedia_bench", format="opus", root=self.root, rounds=1, save=False,
                                    reference="ffmpeg", channels=2, backend="software", refused=(),
                                    machine="cpu", results=self.root / "history.csv")
        self.row = {"stream_id": "a", "codec": "opus", "frames": "1920", "stream_sha256": "1", "output_sha256": "2",
                    "mono_sha256": "3"}
        path = decode.streams.stream_path(self.row, self.root)
        path.parent.mkdir()
        path.write_bytes(VECTOR)

    def test_check_allows_rounding_only(self):
        good = {"samples": "1920", "snr_db": "70.1", "largest": "0.50"}
        for change, code, text in (({}, 0, ""), ({"largest": "1.01"}, 0, "differs by up to 1.01"),
                                   ({"largest": "NaN"}, 0, "differs"), ({"samples": "960"}, 0, "960 samples"),
                                   ({}, 1, "failed")):
            printed = "\n".join(f"{k}={v}" for k, v in (good | change).items())
            done = subprocess.CompletedProcess([], code, "", printed)
            with (self.subTest(text), patch.object(decode.subprocess, "run", return_value=done) as run,
                  redirect_stdout(StringIO()) as out):
                self.assertEqual(decode.check(self.args, {"a": self.row}), not text)
                self.assertIn(text, out.getvalue())
                # Each has its own right output.
                self.assertEqual({(call.args[0][-1], Path(call.args[0][-3]).name) for call in run.call_args_list},
                                 {("1", "3.s16"), ("2", "2.s16")})

    def test_only_official_opus_vectors_supply_a_reference_range(self):
        done = subprocess.CompletedProcess([], 0, "", "samples=1920\nsnr_db=70\nlargest=0.5")
        for provider, verify in [("opus", True), ("synthetic", False)]:
            with patch.object(decode.subprocess, "run", return_value=done) as run:
                self.assertEqual(decode.problem(self.args, self.row | {"provider": provider}, 2), "")
                self.assertEqual("--check-final-range" in run.call_args.args[0], verify)

    def test_mono_may_differ_by_two_steps(self):
        for largest, wrong in (("1", []), ("1.00390625", [2]), ("2", [2]),
                               ("2.00341796875", [1, 2]), ("NaN", [1, 2])):
            done = subprocess.CompletedProcess([], 0, "", f"samples=1920\nsnr_db=70\nlargest={largest}")
            with patch.object(decode.subprocess, "run", return_value=done):
                self.assertEqual([c for c in (1, 2) if decode.problem(self.args, self.row, c)], wrong)

    def test_speed_repeats_the_stream_and_refuses_wrong_decoders(self):
        seen = []

        def side(speed):
            def run(_, stream, count, seconds):
                data = stream.read_bytes()
                packets = len(decode.ogg.read(data)) if data.startswith(b"OggS") else count * 2
                seen.append((packets, seconds))
                return {"realtime": speed, "cpu": 1, "memory": 9}
            return run
        with (patch.object(decode, "SIDES", {"wmedia": side(300), "ffmpeg": side(200)}), patch.object(decode, "LONG", 1),
              patch.object(decode, "check", return_value=True) as check, patch.object(decode.threads, "clock"),
              patch.object(decode, "sound", return_value=(1920, 48_000, 2)),
              patch.object(decode.records, "versions", return_value=version("a", "b")),
              patch.object(decode.process, "machine", return_value="cpu"),
              patch.object(decode.cpu_load, "host", lambda: None),
              patch.object(decode.cpu_load, "alone", lambda _, run: run()), redirect_stdout(StringIO()) as out):
            decode.speed(self.args, {"a": self.row})
            self.assertEqual(seen, [(50, 1), (50, 1)])
            self.assertIn("| a | 300 / 200 | 150.0% |", out.getvalue())
            check.return_value = False
            self.assertRaises(ValueError, decode.speed, self.args, {"a": self.row})

    def test_direct_uses_raw_packets_and_distinguishes_layouts_and_libraries(self):
        args = self.args
        args.reference, args.save = "libopus", True
        values = {"realtime": 200, "cpu": 5, "memory": 9}
        seen = []

        def side(args, path, count, seconds):
            seen.append((path.read_bytes(), count, seconds, args.channels))
            return values

        with (patch.object(decode, "SIDES", {"wmedia": side, "libopus": side}),
              patch.object(decode, "LONG", 1), patch.object(decode, "check", return_value=True),
              patch.object(decode.threads, "clock", side_effect=AssertionError),
              patch.object(decode, "sound", side_effect=lambda a, _: (1920, 48_000, a.channels)),
              patch.object(decode.opus_reference, "prepare", side_effect=[
                  version(str(i)) | {"libopus": "libopus 1"} for i in range(3)]),
              patch.object(decode.process, "machine", return_value="cpu"),
              patch.object(decode.cpu_load, "host"), patch.object(decode.cpu_load, "alone", lambda _, run: run()),
              redirect_stdout(StringIO())):
            for args.channels, args.identity in [(1, "A"), (2, "A"), (1, "B")]:
                decode.speed(args, {"a": self.row})
        self.assertEqual(seen, [(VECTOR, 25, 1, ch) for ch in (1, 1, 2, 2, 1, 1)])
        with redirect_stdout(StringIO()) as out:
            self.assertTrue(decode.report(args, None))
        self.assertIn("a (mono)", out.getvalue())
        self.assertIn("0 of 1 points", out.getvalue())
        args.reference = "ffmpeg"
        with self.assertRaisesRegex(ValueError, "no matching records"):
            decode.report(args, None)

    def test_dual_mono_gets_the_same_packets_and_the_right_channel_header(self):
        args = self.args
        args.channels, args.reference, args.identity = 1, "both", native_identity("libopus 1")
        args.rounds, args.require_target, args.csv, args.save = 3, True, None, True
        seen = []

        def sample(name):
            def run(_, path, count, seconds):
                data = path.read_bytes()
                if name == "ffmpeg":
                    self.assertEqual(data[data.index(b"OpusHead") + 9], 1)
                    self.assertEqual(decode.ogg.read(data), decode.ogg.read_vector(VECTOR) * count)
                else:
                    self.assertEqual(data, VECTOR)
                seen.append(name)
                return {"realtime": 200, "cpu": 5, "memory": 9}
            return run
        sides = ["wmedia", "libopus", "ffmpeg"]
        with (patch.object(decode, "SIDES", {name: sample(name) for name in sides}),
              patch.object(decode, "LONG", 1), patch.object(decode, "check", return_value=True),
              patch.object(decode.threads, "clock"), patch.object(decode, "sound", return_value=(1920, 48000, 1)),
              patch.object(decode.opus_reference, "prepare", return_value=version() | {"libopus": "libopus 1"}),
              patch.object(decode.process, "machine", return_value="cpu"), patch.object(decode.cpu_load, "host"),
              patch.object(decode.cpu_load, "alone", lambda _, run: run()), redirect_stdout(StringIO())):
            self.assertTrue(decode.speed(args, {"a": self.row}))
            self.assertTrue(decode.report(args, None))
        self.assertEqual(seen, sides + sides[1:] + sides[:1] + sides[2:] + sides[:2])
        args.channels = 2
        self.assertRaisesRegex(ValueError, "no matching dual", decode.report, args, None)

    def test_aac_has_limits_for_each_kind_of_stream(self):
        self.args.format = "aac"
        good = {"samples": "4096", "missing": "2048", "largest": "0.3", "rms": "0.01", "bands_db": "0", "snr_db": "90"}
        for name, change, text in (("a", {}, ""), ("a", {"missing": "0"}, "4096 samples for 2048"),
                                   ("a", {"missing": "1024", "samples": "3072"}, "3072 samples"),
                                   ("a", {"largest": "2.01"}, "up to 2.01"), ("a", {"rms": "0.3"}, "RMS 0.3"),
                                   ("a", {"rms": "NaN"}, "RMS NaN"),
                                   ("al18_48", {"largest": "9000", "rms": "800"}, ""),
                                   ("al18_48", {"bands_db": "0.2"}, "noise that is 0.2 dB off")):
            row = self.row | {"stream_id": name, "codec": "aac", "frames": "2048", "mono_sha256": ""}
            done = subprocess.CompletedProcess([], 0, "", "\n".join(f"{k}={v}" for k, v in (good | change).items()))
            with (self.subTest(name=name, change=change), patch.object(decode.subprocess, "run", return_value=done) as run,
                  redirect_stdout(StringIO()) as out):
                self.assertEqual(decode.check(self.args, {name: row}), not text)
                self.assertIn(text, out.getvalue())
                self.assertEqual(Path(run.call_args.args[0][-1]).name, "2.s24")

    def test_windows_may_refuse_a_layout_and_is_less_exact(self):
        self.args.format, self.args.backend = "aac", "mf"
        good = {"samples": "2048", "missing": "0", "largest": "900", "rms": "60", "bands_db": "0", "snr_db": "33"}
        refusal = "packet 0 fails: this codec of Windows does not support more than six channels"
        for name, code, err, text, refused in (("al_sbr_sr_24_2_fsaac24", 0, "", "", []), ("a", 0, "", "up to 900", []),
                                               ("openarena-aac-48k", 0, "", "up to 900", []),
                                               ("a", 1, refusal, "", ["a"]), ("a", 1, "no codec", "failed: no codec", [])):
            row = self.row | {"stream_id": name, "codec": "aac", "frames": "2048", "mono_sha256": ""}
            err = err or "\n".join(f"{k}={v}" for k, v in good.items())
            with (self.subTest(name=name, err=err), redirect_stdout(StringIO()) as out,
                  patch.object(decode.subprocess, "run", return_value=subprocess.CompletedProcess([], code, "", err)) as run):
                self.assertEqual(decode.check(self.args, {name: row}), not text)
                self.assertIn(text, out.getvalue())
                self.assertEqual(self.args.refused, refused)
                self.assertEqual(run.call_args.args[0][4:6], ["--backend", "mf"])

    def test_ffmpeg_gives_the_right_output_of_a_cut(self):
        self.args.format = "aac"
        row = self.row | {"codec": "aac", "output_sha256": ""}
        path = decode.streams.stream_path(row, self.root)
        path.write_bytes(decode.aac.pack([bytes.fromhex("1190"), b"unit"]))
        with patch.object(decode.subprocess, "run") as run:
            out = decode.right_output(self.args, row, 0, self.root)
        cmd = run.call_args.args[0]
        self.assertEqual((cmd[0], cmd[-1]), ("ffmpeg", out))
        self.assertIn(b"A_AAC", Path(cmd[cmd.index("-i") + 1]).read_bytes())


if __name__ == "__main__":
    unittest.main()
