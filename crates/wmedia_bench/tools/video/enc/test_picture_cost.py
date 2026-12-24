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
            self.assertEqual(cmd[7:9], ["1920x1080@30000/1001", "600"])
            self.assertIn("--legacy-gop", cmd)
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

    def test_preset_checks_native_interval_workers_and_stream(self):
        sha = "a" * 64
        tag = "wmedia/4/4/40/gop119"

        def encode(args, path, height, point, ours, pair, **kwargs):
            self.assertEqual((args.mode, height, point, ours), ("recording", 1080, 27, True))
            self.assertEqual((kwargs["fps"], kwargs["frames"]), (Fraction(30000, 1001), 3))
            self.assertEqual(args.encoder_env["WMEDIA_BENCH_WORKERS"], "4")
            self.assertEqual(args.encoder_env["WMEDIA_BENCH_SLICES"], "4")
            args.packet_observer([packet(0), packet(2), packet(1)])
            return [tag, sha]

        with TemporaryDirectory() as tmp:
            quality = Path(tmp) / "quality.csv"
            manifest = Path(tmp) / "clips.csv"
            data = f"mode,clip,point,side,execution,sha256\nrecording,clip,27,wmedia,{tag},{sha}\n"
            quality.write_text(data)
            inputs = [(Path(tmp) / "clip.yuv", 1920, 1080, Fraction(30000, 1001), 3)]
            argv = ["picture_cost", str(quality), "--preset", "mac-dev3", "--split", "dev",
                    "--manifest", str(manifest), "--workers", "4", "--slices", "4", "--details"]
            with (patch("sys.argv", argv), patch.object(costs, "locked_inputs", return_value=inputs) as loader,
                  patch.object(costs.tracks, "measure", encode), redirect_stdout(StringIO()) as out):
                costs.main()
                self.assertEqual(loader.call_args.kwargs["manifest"], manifest)
                row, = csv.DictReader(out.getvalue().splitlines())
                self.assertEqual((row["idr_bytes"], row["inter_bytes"], row["b_bytes"]), ("2", "4", "2"))
                for original, replacement, problem in (("gop119", "gop120", "GOP"),
                                                       ("4/4/", "8/8/", "execution"),
                                                       (sha, "b" * 64, "unverified stream")):
                    quality.write_text(data.replace(original, replacement))
                    with self.assertRaisesRegex(ValueError, problem):
                        costs.main()

    def test_reject_bad_packet_flags_and_sizes(self):
        for bad in (dict(idr="unknown"), dict(packet_bytes="0")):
            with self.assertRaisesRegex(ValueError, "packet data"):
                costs.packet_costs({}, [packet(0), {**packet(1), **bad}], 3, False)


if __name__ == "__main__":
    unittest.main()
