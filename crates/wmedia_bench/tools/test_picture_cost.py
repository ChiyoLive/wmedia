"""Picture grouping, slice-QP and input accounting for picture_cost.py."""
import csv
from contextlib import redirect_stdout
from fractions import Fraction
import hashlib
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import picture_cost as costs


def packet(pts, qp=22):
    return dict(pts=str(pts), idr="true" if pts == 0 else "false",
                slice_qp=str(qp), packet_bytes="2")


class PictureCosts(unittest.TestCase):
    def test_pyramid_and_missing_b(self):
        frames = [packet(0), packet(4, 30), packet(2, 32), packet(1, 35), packet(3, 35)]
        self.assertEqual(costs.breakdown(frames, 3, True), [3, 6, 1, 22, 1, 30, 34])
        self.assertEqual(costs.breakdown([packet(0)], 1, True), [0, 0, 1, 22, 0, "", ""])
        self.assertEqual(costs.breakdown([packet(0)], 0, False), [])
        with self.assertRaises(ValueError):
            costs.breakdown(frames, 1, True)
        with self.assertRaises(ValueError):
            costs.breakdown([packet(0), packet(0)], 1, True)

    def test_locked_rate_length_and_verified_bytes(self):
        stream = bytes(1200)
        sha = hashlib.sha256(stream).hexdigest()

        def encode(cmd, cwd, **kwargs):
            self.assertEqual(cmd[5:7], ["1920x1080@30000/1001", "600"])
            (Path(cwd) / "stream.264").write_bytes(stream)
            with (Path(cwd) / "latency.csv").open("w") as f:
                writer = csv.DictWriter(f, packet(0))
                writer.writeheader()
                writer.writerows(packet(i) for i in range(600))

        with TemporaryDirectory() as tmp:
            quality = Path(tmp) / "quality.csv"
            quality.write_text(f"mode,clip,point,side,sha256\nrecording,clip,27,wmedia,{sha}\n")
            inputs = [(Path(tmp) / "clip.yuv", 1920, 1080, Fraction(30000, 1001), 600)]
            argv = ["picture_cost", str(quality), "--split", "dev", "--details", "--b-frames"]
            with (patch("sys.argv", argv), patch.object(costs, "locked_inputs", return_value=inputs),
                  patch.object(costs.subprocess, "run", encode), redirect_stdout(StringIO()) as out):
                costs.main()
                row, = csv.DictReader(out.getvalue().splitlines())
                self.assertEqual((row["idr_bytes"], row["inter_bytes"]), ("2", "1198"))
                self.assertEqual((row["p_count"], row["b_mean_qp"]), ("599", ""))
                quality.write_text(quality.read_text().replace(sha, "bad"))
                with self.assertRaisesRegex(ValueError, "unverified stream"):
                    costs.main()


if __name__ == "__main__":
    unittest.main()
