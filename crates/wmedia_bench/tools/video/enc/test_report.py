"""Threshold precision, timing isolation and order sensitivity."""
import unittest

import report


class ReportTests(unittest.TestCase):
    def setUp(self):
        key = dict(mode="live", clip="game720", point="8000000")
        self.quality = [dict(key, side=side, sha256=side) for side in ("reference", "wmedia")]
        self.curve = dict(key, psnr_percent="-1", ssim_percent="10", vmaf_percent="2")
        self.log = dict(key, accepted="1", before_cores="0.8", background_cores="1",
                        peak_run_cores="1.5")
        self.timed = [dict(self.quality[side], pair=str(i // 2), wall_fps="100",
                           cpu_s_per_s="1", rss_mib="20", p95_ms="15", p99_ms="18")
                      for i, side in enumerate([0, 1, 1, 0, 0, 1])]

    def test_x264_must_match_the_decoded_execution_settings_even_when_bytes_can_vary(self):
        self.timed[0].update(execution="x264/4", sha256="other")
        with self.assertRaisesRegex(ValueError, "execution settings differ"):
            list(report.summarize(self.quality, self.timed, [self.curve]))

    def test_zero_hash_check_depends_on_the_verified_control(self):
        for row in [*self.quality, *self.timed, self.curve]:
            row["mode"] = "zero"
        self.timed[0]["sha256"] = "changed"
        for tag in ("x264/auto/8/8/0/" + "a"*64 + "/gop120", "openh264/auto/4/4/0/gop120"):
            for row in self.quality + self.timed:
                row["execution"] = tag if row["side"] == "reference" else "wmedia/8/8/0/gop120"
            if tag.startswith("x264/"):
                self.assertEqual(len(list(report.summarize(self.quality, self.timed, [self.curve]))), 1)
                self.timed[1]["sha256"] = "changed"
            with self.assertRaisesRegex(ValueError, "bitstream differs"):
                list(report.summarize(self.quality, self.timed, [self.curve]))
            self.timed[1]["sha256"] = "wmedia"

    def test_mixed_zero_controls_rejected_even_across_clips(self):
        quality = [dict(mode="zero", clip=clip, side="reference", point="1", execution=tag)
                   for clip, tag in [("a", "openh264/auto/4/4/0/gop60"),
                                     ("b", "x264/auto/4/4/0/" + "a"*64 + "/gop60")]]
        with self.assertRaisesRegex(ValueError, "mixed ZeroLatency"):
            list(report.summarize(quality, [], []))

    def test_gate_precedes_display_rounding(self):
        for value, ok in [("9.9999", 1), ("10", 1), ("10.0004", 0), ("n/a", 0),
                          ("nan", 0), ("-inf", 0)]:
            self.curve["ssim_percent"] = value
            row, = report.summarize(self.quality, self.timed, [self.curve])
            self.assertEqual(row[-1], ok)
            if value == "10.0004":
                self.assertEqual(row[7], value)

    def test_split_pairs_do_not_override_ratio_of_medians(self):
        self.timed[1]["wall_fps"] = "89"
        self.timed[2]["wall_fps"] = "111"
        self.timed[5]["wall_fps"] = "110"
        row, = report.summarize(self.quality, self.timed, [self.curve],
                                [dict(self.log, accepted="0"), self.log])
        self.assertEqual(row[5], 110)
        self.assertEqual(row[-6:], [1, 1, 89, 111, 2, 1])

    def test_relative_threshold_even_on_slow_hosts(self):
        for ours, ref, accepted in [(18, 20, 1), (17.99999, 20, 0), (56.97, 22.89, 1),
                                    (89.99999, 100, 0), (90, 100, 1), (120, 200, 0)]:
            for r in self.timed:
                r["wall_fps"] = str(ours if r["side"] == "wmedia" else ref)
            row, = report.summarize(self.quality, self.timed, [self.curve], [self.log])
            self.assertEqual((row[-6], row[-2]), (accepted, 3 * accepted))

    def test_borderline_median_requests_repeat_even_with_unanimous_pairs(self):
        for fps, repeat in [(59, 0), (60, 0), (84, 0), (85, 1), (90, 1), (95, 1), (96, 0)]:
            for row in self.timed:
                if row["side"] == "wmedia":
                    row["wall_fps"] = str(fps)
            row, = report.summarize(self.quality, self.timed, [self.curve], [self.log])
            self.assertEqual(row[-1], repeat)

    def test_load_and_order_must_match(self):
        for log in [[], [self.log, self.log], [dict(self.log, accepted="0")],
                    [self.log, dict(self.log, point="1")], [dict(self.log, before_cores="0.81")],
                    [dict(self.log, background_cores="1.01")], [dict(self.log, peak_run_cores="1.51")]]:
            with self.assertRaises(ValueError):
                report.check_load(self.timed, log)
        self.timed[2], self.timed[3] = self.timed[3], self.timed[2]
        with self.assertRaisesRegex(ValueError, "wrong timing order"):
            report.check_load(self.timed, [self.log])

    def test_invalid_wall_time_cannot_be_hidden_by_median(self):
        for fps in ["nan", "inf", "0", "-1"]:
            self.timed[1]["wall_fps"] = fps
            with self.assertRaisesRegex(ValueError, "invalid timing"):
                list(report.summarize(self.quality, self.timed, [self.curve]))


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
