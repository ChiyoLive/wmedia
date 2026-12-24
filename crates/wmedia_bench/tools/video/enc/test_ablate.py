"""Probe integrity without loading any videos or running an encoder."""
import unittest
from unittest.mock import patch
import os

import ablate
import ablation_report


class AblationTests(unittest.TestCase):
    def test_groups_only_remove_options_from_the_same_mode(self):
        with patch.dict(os.environ, {}, clear=True):
            for mode, count in (("zero", 18), ("live", 36)):
                groups = ablate.variants(mode)
                self.assertEqual(len(groups), count)
                self.assertEqual(len({frozenset(v) for v in groups.values()}), count)
                for v in groups.values():
                    self.assertTrue(set(v) <= set(groups["bare"]))
                    cfg = ablate.config(mode, None, v)
                    self.assertEqual(len(cfg.encoder_env), len(groups["bare"])-len(v))
                    for key in v:
                        self.assertNotIn("WMEDIA_BENCH_" + key, cfg.encoder_env)

    def test_failed_rates_keep_the_control_and_reuse_requires_a_matching_score(self):
        controls, probes = [], []
        for i in (1, 2, 4, 8):
            row = dict(mode="zero", clip="clip", point=str(i * 1000000), side="reference",
                       psnr="40", ssim="0.99", vmaf="95", kbps=str(1000*i), sha256=str(i)*64)
            controls.append(row)
            probes.append(dict(row, variant="omit", status="decoded"))
        probes[0].update(status="BufferExceeded", sha256="")
        with (patch.object(ablate, "variants", return_value={"omit": ["TEST"]}),
              patch.object(ablation_report.scorecard, "inputs", return_value={"clip": {"height": 720}})):
            self.assertEqual(len(list(ablation_report.comparisons(controls, probes))), 7)
            probes[-1]["status"] = "reused"
            with self.assertRaisesRegex(ValueError, "inconsistent"):
                list(ablation_report.comparisons(controls, probes))
            controls.append(dict(controls[-1], side="wmedia"))
            self.assertEqual(len(list(ablation_report.comparisons(controls, probes))), 7)
            probes[-1]["vmaf"] = "100"
            with self.assertRaisesRegex(ValueError, "inconsistent"):
                list(ablation_report.comparisons(controls, probes))
            controls[-1]["clip"] = "elsewhere"
            with self.assertRaisesRegex(ValueError, "unexpected input"):
                list(ablation_report.comparisons(controls, probes))


class EffectsTests(unittest.TestCase):
    def test_all_axes_are_disjoint_omissions_with_an_existing_joint_case(self):
        import ablation_effects as effects
        for mode in ablate.JOINT:
            variants = ablate.variants(mode)
            for joint, a, b in effects.axes(mode):
                self.assertTrue(set(variants[a]).isdisjoint(variants[b]))
                self.assertEqual(set(variants[a]) | set(variants[b]), set(variants[joint]))

    def test_difference_of_changes_and_multiplicative_rates(self):
        from ablation_effects import effect
        def point(rate, psnr, ssim):
            return dict(kbps=rate, psnr=psnr, ssim=ssim, vmaf=2*psnr)
        result = effect(point(100, 40, .90), point(110, 43, .99),
                        point(120, 35, .90), point(145.2, 36, .90))
        for value, expected in zip(result, [10, -2, -10, -4], strict=True):
            self.assertAlmostEqual(value, expected)

    def test_pass_flip_and_missing_points_are_distinct(self):
        import ablation_effects as effects
        groups = {"a": "fixed", "b": "platform", "c": "dev"}
        prior = {"a": (0, 9, 1), "b": (0, 10.00001, 0), "c": (3, 20, 2)}
        result = {"a": (0, 11, 2), "b": (0, 10, 0), "c": ()}
        a = {"a": {"sha256": "1"}, "b": None, "c": {"sha256": "3"}}
        b = {"a": {"sha256": "2"}, "b": {"sha256": "4"}, "c": {"sha256": ""}}
        row = effects.impact("zero", "omit", ["opt"], a, b, prior, result, groups)
        data = dict(zip(effects.IMPACT, row, strict=True))
        self.assertEqual(data["lost_clips"], "a")
        self.assertEqual(data["gained_clips"], "b")
        self.assertEqual(data["lost_curves"], "c")
        self.assertEqual(data["max_increase_pp"], 2)
        for field in ("recovered_points", "changed_hashes", "new_failures"):
            self.assertEqual(data[field], 1)

    def test_internal_pair_costs_require_both_hashes_and_accepted_load(self):
        import ablation_timing as timing
        key = ("live", "demo", 1000000)
        hashes = {key: {"reference": "base", "wmedia": "omit"}}
        info = dict(mode="live", clip="demo", point="1000000")
        logs = [dict(info, before_cores="0.1", background_cores="0.6",
                     peak_run_cores="0.8", accepted="1")]
        rows = [dict(info, side=s, pair=str(i//2), sha256=hashes[key][s], cpu_s_per_s="2", p99_ms="5",
                     wall_fps="110" if s == "wmedia" else "100")
                for i, s in enumerate(("reference", "wmedia", "wmedia", "reference", "reference", "wmedia"))]
        row, = timing.summarize("omit", hashes, rows, logs)
        self.assertAlmostEqual(dict(zip(timing.HEADER, row, strict=True))["fps_change_percent"], 10)
        with self.assertRaisesRegex(ValueError, "missing load"):
            list(timing.summarize("omit", hashes, rows, []))
        rows[0]["sha256"] = "changed"
        with self.assertRaisesRegex(ValueError, "changed"):
            list(timing.summarize("omit", hashes, rows, logs))

    def test_supplement_excludes_the_main_grid_missing_and_identical_streams(self):
        import ablation_timing as timing
        meta = {f"clip{i}": {"height": "720"} for i in range(4)}
        quality, screens = [], []
        for c in meta:
            for p in (1, 2, 4, 8):
                q = dict(mode="zero", clip=c, point=str(p*1000000), side="wmedia", sha256="base")
                quality.append(q)
                for v in ("rare", "common"):
                    digest = "new" if v == "common" or p in (2, 4) else ("base" if p == 1 else "")
                    screens.append(dict(q, variant=v, sha256=digest))
        with (patch.object(ablate, "JOINT", {"zero": {}}),
              patch.object(ablate, "variants", return_value={"rare": [], "common": []}),
              patch.object(timing, "SAMPLES", set(meta)), patch.object(timing, "TOP", set()),
              patch.object(timing.scorecard, "inputs", return_value=meta)):
            primary = list(timing.design(quality, screens))
            self.assertEqual(len(primary), 2)
            self.assertEqual(len(primary[0][-1]), 4)
            (name, _, hashes), = timing.design(quality, screens, supplement=True)
            self.assertEqual(name, ("zero", "rare"))
            self.assertEqual(set(hashes), {("zero", c, 2_000_000) for c in meta})

    def test_credit_stress_reports_only_expected_buffer_errors(self):
        from contextlib import redirect_stderr
        from io import StringIO
        from pathlib import Path
        import subprocess
        import sys
        import ablation_stress as stress
        src = Path("demo.yuv"), 1920, 1080, 60, 120
        msg = "Error: ticks: 17, BufferExceeded"

        def failed(*args, **kwargs):
            print(msg, file=sys.stderr)
            raise subprocess.CalledProcessError(1, "encoder")

        with patch.object(stress.tracks, "measure", failed):
            row = stress.observe(None, src, 1_000_000, "VBV_SKIP")
            self.assertEqual(len(row), len(stress.FIELDS))
            self.assertEqual(row[4:6], ["BufferExceeded", "17"])
            msg = "decode failed"
            with redirect_stderr(StringIO()), self.assertRaises(subprocess.CalledProcessError):
                stress.observe(None, src, 1_000_000, "VBV_SKIP")
