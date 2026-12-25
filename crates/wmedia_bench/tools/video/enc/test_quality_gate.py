"""Exercise the extension policy and the quality driver without a codec."""
import csv
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import quality_gate as gate
import tracks


class ExtensionTests(unittest.TestCase):
    def setUp(self):
        self.grid = tracks.ladder("zero", 720)
        self.sides = {}
        for side, tag in [("reference", "openh264/auto/4/4/0/gop60"), ("wmedia", "wmedia/4/4/0/baseline/gop60")]:
            self.sides[side] = [dict(mode="zero", clip="demo", side=side, point=p,
                                     kbps=p/1000, pair=0, wall_fps="", sha256=f"{p:064x}",
                                     execution=tag, psnr=30+i, ssim=.8+i*.01, vmaf=80+i)
                                for i, p in enumerate(self.grid)]

    def test_disjoint_ranges_require_the_extension_even_if_already_better(self):
        def decide():
            pts = {r["point"] for r in self.sides["reference"]}
            return gate.decide("zero", ["n/a", "1", "0"], self.grid, pts, self.sides)[0]

        for r in self.sides["wmedia"]:
            r["psnr"] += 8
        self.assertEqual(gate.extension("zero", self.grid, self.sides), 500000)
        self.assertEqual(decide(), "UNRESOLVED")
        for side, rows in self.sides.items():
            rows.append(dict(rows[0], point=500000, sha256="a"*64, kbps=500,
                             psnr=29 if side == "reference" else 37, ssim=.79, vmaf=79))
        self.assertEqual(decide(), "PASS_POINTWISE")
        for rows in self.sides.values():
            rows[-1]["point"] = 333333
        self.assertEqual(decide(), "UNRESOLVED")

    def test_recording_moves_five_crf_steps_and_skips_valid_curves(self):
        grid = tracks.ladder("recording", 720)
        for rows in self.sides.values():
            for row, crf in zip(rows, reversed(grid), strict=True):
                row["point"] = crf
        self.assertIsNone(gate.extension("recording", grid, self.sides))
        self.sides["reference"][-1].update(vmaf=81, psnr=34)
        self.assertEqual(gate.extension("recording", grid, self.sides), 17)
        for i, row in enumerate(self.sides["reference"]):
            row["vmaf"] = 90+i
        self.assertEqual(gate.extension("recording", grid, self.sides), 42)

    def test_driver_adds_both_sides_only_for_uncovered_controls(self):
        with TemporaryDirectory() as folder:
            path = Path(folder) / "demo.yuv"
            path.write_bytes(bytes(64 * 64 * 3 // 2 * 41))
            table = path.with_suffix(".csv")

            def run(*reference):
                with table.open("w") as f:
                    writer = csv.DictWriter(f, fieldnames=tracks.AUDITED_HEADER)
                    writer.writeheader()
                    for rows in self.sides.values():
                        writer.writerows(rows)
                cmd = ["tracks", "zero", "quality", "--split", "dev", "--extend-from", str(table),
                       "--workers", "4", "--slices", "4", *reference]
                with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                      patch.object(tracks, "check_control_version"),
                      patch.object(tracks, "locked_inputs", return_value=[(path, 64, 64, 30, 41)]),
                      patch.object(tracks, "measure", return_value=[]) as measure):
                    tracks.main()
                return [call.args[3:5] for call in measure.call_args_list]
            self.assertEqual(run("--openh264", "oh"), [])
            self.sides["reference"][-1].update(vmaf=81, psnr=34)
            expected = [(16000000, False), (16000000, True)]
            self.assertEqual(run("--openh264", "oh"), expected)
            with self.assertRaisesRegex(ValueError, "execution settings"):
                run()
            for r in self.sides["reference"]:
                r["execution"] = "x264/auto/8/8/0/" + "a"*64 + "/gop60"
            for r in self.sides["wmedia"]:
                r["execution"] = "wmedia/4/4/0/high/gop60"
            self.assertEqual(run(), expected)
            self.sides["wmedia"].pop()
            with self.assertRaisesRegex(ValueError, "incomplete"):
                run()

    def test_extensions_do_not_touch_holdouts(self):
        for split in ("validation", "test"):
            cmd = ["tracks", "live", "quality", "--split", split, "--extend-from", "unused"]
            with (patch("sys.argv", cmd), redirect_stderr(StringIO()), self.assertRaises(SystemExit),
                  patch.object(tracks, "locked_inputs") as inputs):
                tracks.main()
            inputs.assert_not_called()
