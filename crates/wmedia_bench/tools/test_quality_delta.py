"""Same-target comparisons keep both sweeps tied to a common control."""
import math
import unittest

import quality_delta
import tracks


class QualityDeltaTests(unittest.TestCase):
    def setUp(self):
        base = dict.fromkeys(tracks.HEADER, "")
        base.update(mode="live", clip="camera720", point="2000000", pair="0",
                    side="reference", kbps="2000", sha256="a" * 64,
                    psnr="35", ssim="0.98", vmaf="82")
        self.ref = base
        self.old = dict(base, side="wmedia", kbps="1500", sha256="b" * 64)
        self.new = dict(self.old, kbps="1900", sha256="c" * 64,
                        psnr="34.5", ssim="0.99", vmaf="83")

    def test_rates_use_requested_bits_and_deltas_use_new_minus_old(self):
        row, = quality_delta.compare([self.old, self.ref], [self.ref, self.new], "live")
        self.assertEqual(row[:7], ["live", "camera720", 2000000, 100, 75, 95, -0.5])
        self.assertAlmostEqual(row[7], 10 * math.log10(2))
        self.assertEqual(row[8], 1)

    def test_saturated_ssim_has_no_finite_delta(self):
        row, = quality_delta.compare([self.ref, self.old], [self.ref, dict(self.new, ssim="1")], "live")
        self.assertEqual(row[7], "n/a")

    def test_crf_only_pairs_curves_and_keeps_both_hashes(self):
        ref, old, new = [dict(r, mode="recording", point="22") for r in (self.ref, self.old, self.new)]
        args = [ref, old], [new, ref, self.ref], "recording"
        with self.assertRaisesRegex(ValueError, "CRF"):
            quality_delta.compare(*args)
        before, after = [dict(zip(tracks.HEADER, r)) for r in quality_delta.compare(*args, curves=True)]
        self.assertEqual(before, dict(old, side="reference"))
        self.assertEqual(after, new)

    def test_refuses_changed_controls_or_unequal_coverage(self):
        baseline = [self.ref, self.old]
        for rows in ([dict(self.ref, sha256="d" * 64), self.new], [dict(self.ref, kbps="1900"), self.new],
                     [self.new], [],
                     [self.ref, dict(self.new, point="1000000")], [self.ref, self.new, self.new]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                quality_delta.compare(baseline, rows, "live")
        with self.assertRaises(ValueError):
            quality_delta.compare([self.old], [self.new], "live")

    def test_refuses_bad_input_on_either_side(self):
        for k, v in (("status", "screen"), ("wall_fps", "120"), ("point", "0"),
                     ("sha256", "z" * 64), ("psnr", "nan"), ("vmaf", "inf"),
                     ("ssim", "1.1"), ("kbps", "0"), ("pair", "1")):
            with self.subTest(k=k), self.assertRaises(ValueError):
                quality_delta.sweep([dict(self.new, **{k: v})], "live")
