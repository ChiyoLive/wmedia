"""Paired rate and score diagnostics remain separate from curve acceptance."""
import unittest

import report


class PointTests(unittest.TestCase):
    def test_measured_rates_and_raw_differences(self):
        key = dict(mode="zero", clip="sample", point="1000000")
        quality = [
            dict(key, side="reference", sha256="a", kbps="1100", psnr="39", ssim=".98", vmaf="92"),
            dict(key, side="wmedia", sha256="b", kbps="1155", psnr="39.5", ssim=".97998", vmaf="93"),
        ]
        timed = [dict(row, pair=str(i), wall_fps="120", cpu_s_per_s=".5", rss_mib="30",
                      p95_ms="9", p99_ms="10") for i in range(3) for row in quality]
        curves = [dict(key, psnr_percent="12", ssim_percent="4", vmaf_percent="-2")]
        legacy, = report.summarize(quality, timed, curves)
        wider, = report.summarize(quality[::-1], timed, curves, deltas=True)
        self.assertEqual(legacy, wider[:-6])
        self.assertEqual(legacy[-1], 0)
        for actual, expected in zip(wider[-6:], [1155, 1100, 5, .5, -.00002, 1], strict=True):
            self.assertAlmostEqual(actual, expected)
        timed[0]["sha256"] = "different"
        with self.assertRaisesRegex(ValueError, "timed bitstream"):
            list(report.summarize(quality, timed, curves, deltas=True))

    def test_invalid_measurements(self):
        control = dict(kbps="900", psnr="32", ssim=".90", vmaf="77")
        for change in [dict(kbps="0"), dict(kbps="-1"), dict(vmaf="nan"), dict(ssim="inf")]:
            with self.subTest(change=change), self.assertRaises(ValueError):
                report.point_deltas(control, control | change)
