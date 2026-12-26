from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import decode
from record_fixtures import version

PACKET = b"\xfc" + bytes(9)
# Two packets of 20 ms.
VECTOR = (len(PACKET).to_bytes(4) + bytes(4) + PACKET) * 2


class DecodeTests(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.args = SimpleNamespace(bin="wmedia_bench", format="opus", root=self.root, rounds=1, save=False,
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

    def test_mono_may_differ_by_two_steps(self):
        for largest, wrong in (("1.99", [2]), ("2.01", [1, 2])):
            done = subprocess.CompletedProcess([], 0, "", f"samples=1920\nsnr_db=70\nlargest={largest}")
            with patch.object(decode.subprocess, "run", return_value=done):
                self.assertEqual([c for c in (1, 2) if decode.problem(self.args, self.row, c)], wrong)

    def test_speed_repeats_the_stream_and_refuses_wrong_decoders(self):
        seen = []

        def side(speed):
            def run(_, stream, seconds):
                packets = decode.ogg.read_vector(stream.read_bytes())
                self.assertEqual(decode.ogg.read(stream.with_suffix(".ogg").read_bytes()), packets)
                seen.append((len(packets), seconds))
                return {"realtime": speed, "cpu": 1, "memory": 9}
            return run
        with (patch.object(decode, "SIDES", {"wmedia": side(300), "ffmpeg": side(200)}), patch.object(decode, "LONG", 1),
              patch.object(decode, "check", return_value=True) as check, patch.object(decode.threads, "clock"),
              patch.object(decode.records, "versions", return_value=version("a", "b")),
              patch.object(decode.process, "machine", return_value="cpu"),
              patch.object(decode.cpu_load, "host", lambda: None),
              patch.object(decode.cpu_load, "alone", lambda _, run: run()), redirect_stdout(StringIO()) as out):
            decode.speed(self.args, {"a": self.row})
            self.assertEqual(seen, [(50, 1), (50, 1)])
            self.assertIn("| a | 300 / 200 | 150% |", out.getvalue())
            check.return_value = False
            self.assertRaises(ValueError, decode.speed, self.args, {"a": self.row})


if __name__ == "__main__":
    unittest.main()
