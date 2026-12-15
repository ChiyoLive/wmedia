"""Timing and geometry checks for tracks.py, without requiring external encoders."""
import csv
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

    def test_credit_is_spent_before_refill(self):
        rows = [{"packet_bytes": n} for n in (100, 3, 3, 4)]
        tracks.check_live_budget(rows, 800, 30)
        with self.assertRaisesRegex(ValueError, "decode index 1"):
            tracks.check_live_budget([rows[0], rows[-1]], 800, 30)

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
