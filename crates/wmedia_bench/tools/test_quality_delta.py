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

    def test_stream_rate_changes_use_the_old_stream_as_denominator(self):
        row, = quality_delta.rate_changes([self.ref, self.old], [self.new, self.ref], "live")
        self.assertEqual(row[:5], ["live", "camera720", 2000000, 1500, 1900])
        self.assertAlmostEqual(row[5], 100 * 400 / 1500)

    def test_rate_changes_accept_crf_zero_and_require_matching_controls(self):
        ref, old, new = [dict(r, mode="recording", point="0") for r in (self.ref, self.old, self.new)]
        row, = quality_delta.rate_changes([ref, new], [ref, old], "recording")
        self.assertEqual(row[:5], ["recording", "camera720", 0, 1900, 1500])
        self.assertAlmostEqual(row[5], -100 * 400 / 1900)
        for changed in ([dict(ref, ssim="0.97"), old], [old], [ref, dict(old, kbps="0")]):
            with self.assertRaises(ValueError):
                quality_delta.rate_changes([ref, new], changed, "recording")

    def test_shared_quality_keeps_a_single_control_and_both_candidates(self):
        pair = [self.ref, self.old]
        points = quality_delta.shared_points(pair, [self.new, self.ref], "live")
        rows = [dict(zip(tracks.HEADER, row, strict=True)) for row in points]
        self.assertEqual(rows, [self.ref, dict(self.old, side="previous"), self.new])
        changed = [dict(self.ref, sha256="d" * 64), self.new]
        with self.assertRaisesRegex(ValueError, "changed control"):
            list(quality_delta.shared_points(pair, changed, "live"))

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

    def test_one_vote_per_work_and_leave_one_out_range(self):
        manifest = {k: {"content_id": k[0]} for k in ("a1", "a2", "b1", "c1", "d1")}
        rows = [dict(mode="recording", clip=clip, psnr_delta_db=value, ssim_delta_db="n/a",
                     vmaf_delta=value if clip != "a2" else "n/a")
                for clip, value in zip(manifest, ["-2", "-4", "0", "1", "3"])]
        psnr, ssim, vmaf = quality_delta.by_content(rows, "recording", set(manifest), manifest)
        self.assertEqual(psnr, ["recording", "psnr_delta_db", 5, 4, 4, 2, 1, 1, 0.5, 0, 1, "a", -3])
        self.assertEqual(ssim[4:], [0, 0, 0, 0, "n/a", "n/a", "n/a", "", "n/a"])
        self.assertEqual(vmaf[4:], [3, 2, 1, 0, 1, 0.5, 2, "b", 0])

    def test_single_work_has_no_leave_one_out_range(self):
        row = dict(mode="live", clip="a", psnr_delta_db="1", ssim_delta_db="0", vmaf_delta="0")
        out = quality_delta.by_content([row], "live", {"a"}, {"a": {"content_id": "x"}})
        self.assertEqual(out[0][-5:], [1, "n/a", "n/a", "x", 1])

    def test_refuses_missing_or_unexpected_content_deltas(self):
        row = dict(mode="live", clip="a", psnr_delta_db="1", ssim_delta_db="0", vmaf_delta="0")
        manifest = {"a": {"content_id": "x"}}
        for rows in ([], [row, row], [dict(row, mode="zero")], [dict(row, clip="b")],
                     [dict(row, vmaf_delta="nan")]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                quality_delta.by_content(rows, "live", {"a"}, manifest)
        with self.assertRaises(ValueError):
            quality_delta.by_content([row], "live", {"a"}, {})
        with self.assertRaises(ValueError):
            quality_delta.by_content([row], "live", {"a", "b"}, manifest)
