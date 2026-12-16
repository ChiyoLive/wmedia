"""Timing and geometry checks for tracks.py, without requiring external encoders."""
from contextlib import redirect_stderr, redirect_stdout
import csv
import sys
from io import StringIO
from tempfile import TemporaryDirectory
from fractions import Fraction
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import tracks


class TrackTests(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(mode="live", tools="aq", encoder=Path("bench"),
                                    test="screen", flat_b=False, no_bframes=False)

    def test_locked_inputs_only_verify_the_requested_split(self):
        rows = {
            "excluded": dict(split="test"),
            "chosen": dict(split="dev", width="1920", height="1080", fps="30000/1001",
                           frame_count="600", clip_id="chosen", pixel_sha256="abcd"),
        }
        with (patch.object(tracks, "load", return_value=rows),
              patch.object(tracks.corpus, "check_pair") as check,
              patch.object(tracks.corpus, "pixels") as pixels):
            path = Path("cache/clips/abcd/chosen.yuv")
            self.assertEqual(list(tracks.locked_inputs("dev", Path("cache"))),
                             [(path, 1920, 1080, Fraction(30000, 1001), 600)])
            check.assert_called_once_with(rows, rows)
            pixels.assert_called_once_with(rows["chosen"], path)
            pixels.side_effect = ValueError("pixel hash")
            with self.assertRaisesRegex(ValueError, "pixel hash"):
                list(tracks.locked_inputs("dev", Path("cache")))

    def test_locked_inputs_exclude_geometry_overrides_and_zero(self):
        for args in [["zero"], ["live", "--frames", "120"], ["live", "game720.yuv"],
                     ["live", "--format", "1280x720@60"]]:
            with (self.subTest(args=args), redirect_stderr(StringIO()),
                  patch("sys.argv", ["tracks", args[0], "quality", "--split", "dev", *args[1:]]),
                  self.assertRaises(SystemExit) as exc):
                tracks.main()
            self.assertEqual(exc.exception.code, 2)

    def test_keep_going_emits_no_placeholder_and_still_fails(self):
        with TemporaryDirectory() as tmp:
            source = Path(tmp) / "small.yuv"
            source.write_bytes(bytes(64 * 64 * 3 // 2 * 41))
            cmd = ["tracks", "live", "quality", str(source), "--format", "64x64@25",
                   "--frames", "41", "--side", "candidate"]
            out, err = StringIO(), StringIO()
            with (patch("sys.argv", cmd + ["--keep-going"]),
                  patch.object(tracks, "measure", side_effect=[ValueError("vbv"), [2], [4], [8]]),
                  redirect_stdout(out), redirect_stderr(err),
                  self.assertRaisesRegex(SystemExit, "1 measurements failed")):
                tracks.main()
            self.assertEqual(out.getvalue().splitlines()[1:], ["2", "4", "8"])
            self.assertIn("FAILED_POINT live small 1000000 wmedia 0 vbv", err.getvalue())
            with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                  patch.object(tracks, "measure", side_effect=ValueError("vbv")) as measure,
                  self.assertRaisesRegex(ValueError, "vbv")):
                tracks.main()
            measure.assert_called_once()

    def test_native_geometry_is_shared_by_both_encoders(self):
        def command(ours, width, fps):
            return tracks.command(self.args, "source", 1080, 8000000, ours,
                                  width=width, fps=fps, frames=600)
        self.assertEqual(command(True, 1920, 60)[5:7], [1080, 600])
        self.assertEqual(command(True, 2340, 30)[5:7], ["2340x1080@30", 600])
        ref = command(False, 2340, 30)
        for flag, value in [("--fps", 30), ("--frames", 600), ("--input-res", "2340x1080")]:
            self.assertEqual(ref[ref.index(flag)+1], value)
        fps = Fraction(30000, 1001)
        self.assertEqual(command(True, 1920, fps)[5], "1920x1080@30000/1001")
        ref = command(False, 1920, fps)
        self.assertEqual(str(ref[ref.index("--fps")+1]), "30000/1001")

    def test_ffmpeg_live_reference(self):
        self.args.ffmpeg_x264 = True
        fps = Fraction(30000, 1001)
        ref = tracks.command(self.args, "source", 720, 4000000, False,
                             width=1280, fps=fps, frames=120)
        self.assertEqual(ref[0], "ffmpeg")
        for flag, value in [("-framerate", fps), ("-video_size", "1280x720"),
                            ("-frames:v", 120), ("-threads:v", 4), ("-g", 60),
                            ("-preset", "veryfast"), ("-profile:v", "high"),
                            ("-c:v", "libx264"), ("-b:v", 4000000),
                            ("-maxrate", 4000000), ("-bufsize", 4000000)]:
            self.assertEqual(ref[ref.index(flag)+1], value)
        for mode, extra in [("zero", []), ("recording", []), ("live", ["--flat-b"]),
                            ("live", ["--no-bframes"])]:
            with (patch("sys.argv", ["tracks", mode, "quality", "--ffmpeg-x264", *extra]),
                  redirect_stderr(StringIO()) as err, self.assertRaises(SystemExit)):
                tracks.main()
            self.assertIn("--ffmpeg-x264 requires Live", err.getvalue())

    def test_child_process_accounting(self):
        with TemporaryDirectory() as tmp, redirect_stderr(StringIO()):
            fps, cpu, memory = tracks.timed([sys.executable, "-c", "print(42)"], Path(tmp), 1, 1)
            self.assertGreater(fps, 0)
            self.assertGreaterEqual(cpu, 0)
            self.assertGreater(memory, 0)
            self.assertEqual((Path(tmp) / "tool.log").read_text().strip(), "42")

    def test_format_parses_exact_native_rates(self):
        for rate in ("24", "25", "50", "24000/1001", "30000/1001", "60000/1001"):
            self.assertEqual(tracks.parse_format(f"1920x1080@{rate}"), (1920, 1080, Fraction(rate)))
        for bad in ("0", "29.97", "30/0", "0/1", "-25", "30/1/2", "2147483648", "1/4294967296"):
            with self.subTest(rate=bad), self.assertRaises(ValueError):
                tracks.parse_format(f"1920x1080@{bad}")

    def test_credit_is_spent_before_refill(self):
        rows = [{"packet_bytes": n} for n in (100, 3, 3, 4)]
        tracks.check_live_budget(rows, 800, 30)
        with self.assertRaisesRegex(ValueError, "decode index 1"):
            tracks.check_live_budget([rows[0], rows[-1]], 800, 30)

    def test_fractional_refill_survives_a_full_bucket(self):
        fps = Fraction(30000, 1001)
        # Refills are 39 then 40 bits. The first remainder survives saturation.
        rows = [{"packet_bytes": n} for n in (1, 149, 5)]
        tracks.check_live_budget(rows, 1192, fps)
        with self.assertRaisesRegex(ValueError, "decode index 1"):
            tracks.check_live_budget(rows[1:], 1192, fps)

    def test_fractional_rate_keeps_decimal_csv_and_exact_deadline(self):
        def run(cmd, cwd, frames, fps):
            (cwd / "stream.264").write_bytes(bytes(410))
            with (cwd / "latency.csv").open("w") as f:
                writer = csv.writer(f)
                writer.writerow(["packet_bytes", "encode_ns", "latency_ns", "in_flight"])
                for i in range(frames):
                    writer.writerow([10, 10000000, 33366666 + (i == 0), 11])
            return [0, 0, 0]

        with patch.object(tracks, "timed", run):
            row = tracks.measure(self.args, Path("source"), 1080, 2000000, True, 0,
                                 width=1920, fps=Fraction(30000, 1001), frames=41)
        self.assertIsInstance(row[5], float)
        self.assertAlmostEqual(row[5], 2400/1001)
        self.assertEqual(row[13], 1)

    def test_measurement_uses_duration_and_nearest_ranks(self):
        def run(cmd, cwd, frames, fps):
            self.assertEqual((frames, fps), (60, 30))
            (cwd / "stream.264").write_bytes(bytes(600))
            with (cwd / "latency.csv").open("w") as f:
                writer = csv.writer(f)
                writer.writerow(["packet_bytes", "encode_ns", "latency_ns", "in_flight"])
                for i in range(1, frames + 1):
                    writer.writerow([10, 10000000, i * 1000000, 11])
            return [0, 0, 0]

        with patch.object(tracks, "timed", run):
            row = tracks.measure(self.args, Path("source"), 590, 2000000, True, 0,
                                 width=1280, fps=30, frames=60)
        self.assertEqual(row[5], 2.4)
        self.assertEqual(row[10:14], [100, 57, 60, 27])


if __name__ == "__main__":
    unittest.main()
