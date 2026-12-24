"""Same-target comparisons keep both sweeps tied to a common control."""
import math
import unittest
from unittest.mock import patch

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

    def replay_rows(self):
        refs = [dict(self.ref, point=str(p)) for p in (1000000, 2000000, 4000000, 8000000)]
        both = refs + [dict(self.old, point=r["point"]) for r in refs]
        return both, [dict(refs[0], sha256="d" * 64, kbps="1880"), *refs[1:]]

    def test_control_effect_uses_only_the_two_reference_curves(self):
        first, variant = self.replay_rows()
        result = "mode,clip,psnr_percent,ssim_percent,vmaf_percent\nlive,camera720,1,2,3\n"
        for original in (first, first[:4]):
            with patch.object(quality_delta, "integrate", return_value=result) as integrate:
                self.assertEqual(quality_delta.control_effect(original, reversed(variant), "live", "bd"),
                                 result)
            rows, binary = integrate.call_args.args
            self.assertEqual(binary, "bd")
            paired = [dict(zip(tracks.HEADER, r, strict=True)) for r in rows]
            self.assertEqual(paired[::2], first[:4])
            self.assertEqual(paired[1::2], [dict(r, side="wmedia") for r in variant])
        self.assertTrue(all(r["side"] == "reference" for r in variant))

    def test_control_effect_rejects_incomplete_or_mixed_grids(self):
        first, variant = self.replay_rows()
        for a, b in ((first[4:], variant), (first[:-1], variant), (first[:4], first),
                     (first[:3], variant[:3]), (first, variant[:3]), (first, variant * 2)):
            with self.assertRaises(ValueError):
                quality_delta.control_effect(a, b, "live", "unused")

    def test_tool_points_keep_all_four_roles_and_the_original_control(self):
        first, reference = self.replay_rows()
        variant = first[:4] + [dict(self.new, point=r["point"]) for r in reference]
        result = quality_delta.tool_points(iter(first), reversed(variant), reversed(reference), "live")
        rows = [dict(zip(tracks.HEADER, r, strict=True)) for r in result]
        self.assertEqual(rows[::4], first[:4])
        self.assertEqual(rows[1::4], first[4:])
        self.assertEqual(rows[2::4], [dict(r, side="reference_variant") for r in reference])
        self.assertEqual(rows[3::4], [dict(r, side="wmedia_variant") for r in variant[4:]])
        for candidate, control in ((variant, reference[:-1]), (variant, first),
                                   (variant[:-1], reference), (reference + variant[4:], reference)):
            with self.assertRaises(ValueError):
                quality_delta.tool_points(first, candidate, control, "live")

    def test_replay_only_swaps_references_and_preserves_missing_metrics(self):
        first, replay = self.replay_rows()
        header = "mode,clip,psnr_percent,ssim_percent,vmaf_percent\n"
        tables = [header + "live,camera720,7,9.999999,n/a", header + "live,camera720,6,10.000001,8"]
        with patch.object(quality_delta, "integrate", side_effect=tables) as calc:
            row, = quality_delta.control_replay(first, reversed(replay), "live", "bd")
        self.assertEqual(row, ["live", "camera720", 4, 1, 6.0, "7", "9.999999", "n/a", "6", "10.000001", "8"])
        self.assertEqual(len(row), len(quality_delta.REPLAY_HEADER))
        for call, refs in zip(calc.call_args_list, (first[:4], replay), strict=True):
            rows, binary = call.args
            self.assertEqual(binary, "bd")
            paired = [dict(zip(tracks.HEADER, r, strict=True)) for r in rows]
            self.assertEqual(paired[::2], refs)
            self.assertEqual(paired[1::2], first[4:])

    def test_replay_requires_equal_grids_and_consistent_hashes(self):
        first, replay = self.replay_rows()
        for old, new in ((first, replay[:-1]), (first[1:], replay), (first[:-1], replay),
                         (first, first), (first, replay * 2), (first[1:4] + first[5:], replay[1:]),
                         (first, [dict(replay[0], point="100000"), *replay[1:]]),
                         (first, [dict(replay[0], sha256="a" * 64), *replay[1:]])):
            with self.subTest(before=len(old), after=len(new)), self.assertRaises(ValueError):
                quality_delta.control_replay(old, new, "live", "bd")

    def test_replay_accepts_archived_six_decimal_bitrate_only(self):
        first, _ = self.replay_rows()
        first[0]["kbps"] = "1657.401667"
        replay = [dict(first[0], kbps="1657.4016666666666"), *first[1:4]]
        result = "mode,clip,psnr_percent,ssim_percent,vmaf_percent\nlive,camera720,7,8,9"
        with patch.object(quality_delta, "integrate", return_value=result) as calc:
            row, = quality_delta.control_replay(first, replay, "live", "bd")
        self.assertEqual(row[3:5], [0, 0])
        self.assertEqual(calc.call_args_list[0], calc.call_args_list[1])
        for field in ("psnr", "ssim", "vmaf"):
            changed = [dict(replay[0], **{field: "0.5"}), *replay[1:]]
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "identical control"):
                quality_delta.control_replay(first, changed, "live", "bd")

    def test_replay_requires_exactly_one_curve_per_clip(self):
        first, replay = self.replay_rows()
        for rows in ("", "live,other,2,1,1", "live,camera720,2,nan,1", "live,camera720,2,1,1\n" * 2):
            text = "mode,clip,psnr_percent,ssim_percent,vmaf_percent\n" + rows
            with (self.subTest(rows=rows), patch.object(quality_delta, "integrate", return_value=text),
                  self.assertRaises(ValueError)):
                quality_delta.control_replay(first, replay, "live", "bd")

    def test_crf_tail_extends_only_both_wmedia_curves_and_checks_replay(self):
        def main(row):
            return [dict(r, mode="recording", point=str(p), clip=clip)
                    for clip in ("camera720", "other") for p in (22, 27, 32, 37)
                    for r in (self.ref, row)]

        def extra(row):
            return [dict(row, mode="recording", point=str(p)) for p in (47, 37, 42)]

        old, new = main(self.old), main(self.new)
        a, b = extra(self.old), extra(self.new)
        runs = list(quality_delta.crf_sweeps(old, new, a, b))
        self.assertEqual([(p, len(rows)) for p, rows in runs], [(37, 12), (42, 14), (47, 16)])
        for last, rows in runs:
            self.assertEqual({r[1] for r in rows}, {"camera720"})
            for side, digest in (("reference", "a"), ("previous", "b"), ("wmedia", "c")):
                end = 37 if side == "reference" else last
                self.assertEqual([(int(r[2]), r[-1]) for r in rows if r[3] == side],
                                 [(p, digest * 64) for p in range(22, end + 1, 5)])
        for left, right in ((a, b[:-1]), ([], []), (a[1:], b[1:]), (b, a), (a, a),
                            (a + a[:1], b), (a, [dict(r, side="reference") for r in b]),
                            (a, [dict(r, clip="other") for r in b])):
            with self.subTest(left=len(left), right=len(right)), self.assertRaises(ValueError):
                list(quality_delta.crf_sweeps(old, new, left, right))
        with self.assertRaisesRegex(ValueError, "standard Recording"):
            list(quality_delta.crf_sweeps(old[2:], new[2:], a, b))
        for field in quality_delta.MEASUREMENTS:
            changed = [dict(r, **{field: "1"}) if r["point"] == "37" else r for r in b]
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "CRF 37"):
                list(quality_delta.crf_sweeps(old, new, a, changed))
        with self.assertRaisesRegex(ValueError, "changed control"):
            list(quality_delta.crf_sweeps(old, [dict(new[0], psnr="32"), *new[1:]], a, b))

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
