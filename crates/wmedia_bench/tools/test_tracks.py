"""Timing and geometry checks for tracks.py, without requiring external encoders."""
import csv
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
