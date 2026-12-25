"""Whole-clip gates must preserve missed attempts and the locked denominator."""
import unittest

import scorecard
import tracks


class ScorecardTests(unittest.TestCase):
    def setUp(self):
        self.meta = dict(clip_id="demo", content_id="work", category="screen", width="1280",
                         height="720", fps="30", frame_count="120", split="dev")
        self.quality = []
        self.first = {}
        self.curve = dict(mode="live", clip="demo", psnr_percent="0", ssim_percent="10", vmaf_percent="-1")
        for i, p in enumerate(tracks.ladder("live", 720)):
            for side in ("wmedia", "reference"):
                self.quality.append(dict(mode="live", clip="demo", point=str(p), side=side, kbps=p/1000,
                                         sha256=f"{side}{p}", psnr=35+i, ssim=.85+i*.01, vmaf=80+i))
            self.first["live", "demo", p] = dict(speed_point_ok=1, repeat_recommended=0, fps=101+i,
                                                relative_percent=101+i, cpu_s_per_s=1, rss_mib=21, p99_ms=102)
        self.key = ("live", "demo", 1_000_000)
        self.repeat = {self.key: self.first[self.key].copy()}
        self.delay = {k: (11, 18) for k in self.first}

    def result(self):
        processes = [[dict(mode=m, clip=c, point=str(p), side="wmedia", late=60) for m, c, p in rows]
                     for rows in (self.first, self.repeat)]
        row, = scorecard.score(["live"], {"demo": self.meta}, self.quality, [self.curve],
                               self.first, self.repeat, processes, self.delay)
        return dict(zip(scorecard.FIELDS, row, strict=True))

    def test_zero_requires_matching_profile_and_control(self):
        first = {("zero", c, p): r for (_, c, p), r in self.first.items()}
        processes = [[dict(mode=m, clip=c, point=p, side="wmedia", late=0) for m, c, p in first]] * 2

        def result(rows):
            out, = scorecard.score(["zero"], {"demo": self.meta}, rows, [dict(self.curve, mode="zero")],
                                   first, first, processes)
            return dict(zip(scorecard.FIELDS, out, strict=True))

        for tag, profile in [("x264/auto/8/8/0/" + "a"*64, "high"), ("openh264/auto/4/4/0", "baseline")]:
            rows = [dict(r, mode="zero", execution=(tag if r["side"] == "reference"
                                                    else f"wmedia/8/8/0/{profile}") + "/gop60") for r in self.quality]
            scored = result(rows)
            self.assertEqual((scored["profile"], scored["control"], scored["passed"]), (profile, tag.split("/")[0], 1))
            legacy = [dict(r, execution=r["execution"].replace(f"/{profile}/", "/")) for r in rows]
            self.assertEqual(result(legacy)["status"], "COMPARISON_ONLY")
            with self.assertRaisesRegex(ValueError, "mixed ZeroLatency profiles"):
                result([legacy[0], *rows[1:]])
            wrong = "baseline" if profile == "high" else "high"
            with self.assertRaisesRegex(ValueError, "profile and control"):
                result([dict(r, execution=r["execution"].replace(profile, wrong)) for r in rows])
        self.assertEqual(result([dict(r, mode="zero") for r in self.quality])["control"], "openh264")
        with self.assertRaisesRegex(ValueError, "mixed ZeroLatency"):
            result(rows + [dict(rows[1], clip="other", execution="x264/auto/8/8/0/" + "a"*64 + "/gop60")])

    def test_delay_is_a_separate_pointwise_requirement(self):
        self.delay[self.key] = (12, 12)
        self.assertEqual(self.result()["passed"], 1)
        self.delay[self.key] = (12, 11)
        r = self.result()
        self.assertEqual((r["quality_ok"], r["speed_ok"], r["delay_ok"], r["passed"]), (1, 1, 0, 0))
        self.assertEqual(r["worst_delay_delta_frames"], 1)
        del self.delay[self.key]
        self.assertEqual(self.result()["delay_points"], 3)
        self.assertEqual(self.result()["passed"], 0)

    def test_export_identifies_the_control_and_candidate_worker_counts(self):
        self.assertEqual(self.result()["control_thread_request"], "archive-4")
        for row in self.quality:
            row["execution"] = ("wmedia/8/8/10" if row["side"] == "wmedia" else
                                "x264/auto/12/4/10/" + "a" * 64) + "/gop60"
        result = self.result()
        self.assertEqual([result[k] for k in scorecard.FIELDS[-7:]], ["auto", "12", "4", "8", "8", 10, 60])
        candidate = next(r for r in self.quality if r["side"] == "wmedia")
        candidate["execution"] = "wmedia/8/8/10/gop120"
        with self.assertRaisesRegex(ValueError, "GOP"):
            self.result()
        candidate["execution"] = "wmedia/8/4/10/gop60"
        with self.assertRaisesRegex(ValueError, "mixed execution"):
            self.result()
        candidate["execution"] = "wmedia/8/8/40/gop60"
        with self.assertRaisesRegex(ValueError, "lookahead"):
            self.result()

    def test_delay_thread_policy_when_exported(self):
        self.assertEqual(scorecard.delay_policy(self.quality, "old-digest"), "4")
        for r in self.quality:
            if r["side"] == "reference":
                r["execution"] = "x264/auto/12/4/10/" + "a" * 64
        self.assertEqual(scorecard.delay_policy(self.quality, {}), "auto")
        with self.assertRaisesRegex(ValueError, "thread policies differ"):
            scorecard.delay_policy(self.quality, {"x264_threads": "4"})

    def test_delay_must_match_inputs_binaries_and_threads(self):
        row = dict(mode="live", clip="demo", point="1000000", frames="120", x264_threads="4",
                   wmedia_sha256="wmedia1000000", reference_sha256="reference1000000",
                   probe_sha256="e" * 64, wmedia_delay=11, wmedia_pending=11,
                   reference_delay=18, reference_pending=18)
        validate = lambda rows: scorecard.delay_points(rows, self.quality, {"demo": self.meta}, "4")
        self.assertEqual(validate([row]), {self.key: (11, 18)})
        for data in [[row, row], [dict(row, frames="60")], [dict(row, wmedia_sha256="changed")],
                     [dict(row, x264_threads="auto")], [dict(row, reference_pending=25)],
                     [dict(row, wmedia_pending=10)]]:
            with self.assertRaises(ValueError):
                validate(data)

    def test_recording_uses_crf_points_without_abr_error(self):
        points = tracks.ladder("recording", 720)
        rows = [dict(row, mode="recording", point=str(points[i//2]))
                for i, row in enumerate(self.quality)]
        curve = dict(self.curve, mode="recording")
        result, = scorecard.score(["recording"], {"demo": self.meta}, rows, [curve], {}, {}, [[], []])
        r = dict(zip(scorecard.FIELDS, result, strict=True))
        self.assertEqual((r["points"], r["verified"], r["quality_ok"], r["passed"]), (4, 4, 1, 0))
        self.assertEqual((r["min_rate_delta_percent"], r["max_rate_delta_percent"]), ("", ""))

    def test_worst_ratio_requires_an_independent_repeat(self):
        self.assertEqual(self.result()["passed"], 1)
        self.assertEqual(self.result()["max_late_percent"], 50)
        self.repeat.clear()
        self.assertEqual(self.result()["missing_repeats"], 1)
        self.assertEqual(self.result()["passed"], 0)

    def test_miss_on_either_sweep_fails(self):
        for first, repeat in ((0, 1), (1, 0), (0, 0)):
            self.first[self.key]["speed_point_ok"] = first
            self.repeat[self.key]["speed_point_ok"] = repeat
            self.assertEqual(self.result()["speed_passes"], 3)
            self.assertEqual(self.result()["passed"], 0)

    def test_omitted_and_incomplete_clips_never_pass(self):
        self.quality.pop()
        self.assertEqual(self.result()["verified"], 3)
        self.assertEqual(self.result()["passed"], 0)
        self.first.clear()
        self.repeat.clear()
        self.quality.clear()
        self.assertEqual(self.result()["timed"], 0)
        self.assertEqual(self.result()["passed"], 0)

    def test_extensions_cannot_hide_an_original_miss(self):
        self.quality[-1]["point"] = "16000000"
        self.assertEqual(self.result()["points"], 5)
        self.assertEqual(self.result()["speed_ok"], 0)
        self.assertEqual(self.result()["quality_ok"], 0)

    def test_unrounded_and_invalid_curves(self):
        for v in ("10.0001", "n/a", "inf", "nan"):
            self.curve["ssim_percent"] = v
            self.assertEqual(self.result()["passed"], 0)

    def test_duplicate_control_is_not_a_measured_quality_loss(self):
        self.quality[-1]["sha256"] = self.quality[-3]["sha256"]
        for k in scorecard.METRICS:
            self.curve[k] = "n/a"
        r = self.result()
        self.assertEqual(r["quality_issue"], "duplicate reference stream")
        self.assertEqual(r["passed"], 0)

    def test_repeat_plan_includes_prior_and_flagged_points(self):
        for clip in ("camera720", "cdef-dance"):
            points = {(m, clip, p): r for (m, _, p), r in self.first.items()}
            self.assertEqual(scorecard.repeat_points(points), set(points))
        self.first["live", "demo", 8000000]["repeat_recommended"] = 1
        self.assertEqual(scorecard.repeat_points(self.first), {self.key, ("live", "demo", 8000000)})

    def saturate_control(self):
        self.quality[-1] = dict(self.quality[-3], point=self.quality[-1]["point"])
        self.curve.update(dict.fromkeys(scorecard.METRICS, "n/a"))

    def test_pointwise_preserves_each_control_and_all_other_gates(self):
        self.assertEqual(self.result()["status"], "PASS_BD_RATE")
        self.saturate_control()
        r = self.result()
        self.assertEqual((r["passed"], r["status"]), (1, "PASS_POINTWISE"))
        self.assertEqual(r["pointwise_matches"],
                         "1000000=1000000 2000000=2000000 4000000=4000000 8000000=4000000")
        self.assertEqual([r[k] for k in scorecard.METRICS], ["n/a"] * 3)
        self.delay[self.key] = (13, 12)
        self.assertEqual(self.result()["status"], "FAIL_LATENCY")
        self.repeat.clear()
        r = self.result()
        self.assertEqual((r["quality_status"], r["status"], r["passed"]),
                         ("PASS_POINTWISE", "FAIL_SPEED", 0))
        self.quality.pop()
        self.assertEqual(self.result()["status"], "FAIL_CORRECTNESS")

    def test_pointwise_uses_actual_rate_and_one_candidate_for_all_metrics(self):
        self.saturate_control()
        self.quality[0]["kbps"] = "1100"
        self.assertEqual(self.result()["passed"], 1)
        self.quality[0]["kbps"] = "1100.000001"
        self.assertEqual(self.result()["status"], "UNRESOLVED")
        self.quality[0].update(kbps=1000, vmaf=79.999999)
        self.assertEqual(self.result()["passed"], 0)
        self.quality[2]["kbps"] = 1099
        self.assertEqual(self.result()["status"], "PASS_POINTWISE")

    def test_pointwise_never_rescues_candidate_anomalies(self):
        self.saturate_control()
        self.quality[-2]["vmaf"] = 81.9
        self.assertEqual(self.result()["status"], "FAIL_QUALITY")
        self.quality[-2] = dict(self.quality[-4], point=self.quality[-2]["point"])
        self.assertEqual(self.result()["status"], "FAIL_QUALITY")

    def test_pointwise_never_rescues_a_defined_loss(self):
        self.quality[-1]["ssim"] = .865  # reversal only in the control
        self.curve["ssim_percent"] = "n/a"
        self.assertEqual(self.result()["status"], "PASS_POINTWISE")
        self.curve["vmaf_percent"] = "10.000001"
        self.assertEqual(self.result()["status"], "FAIL_QUALITY")
        self.curve["vmaf_percent"] = "n/a"  # unexplained missing integral
        self.assertEqual(self.result()["status"], "UNRESOLVED")

    def test_no_unverified_or_inconsistent_fallback(self):
        self.saturate_control()
        self.curve.pop("ssim_percent")
        self.assertEqual(self.result()["status"], "UNRESOLVED")
        self.curve["ssim_percent"] = "n/a"
        self.quality[-1]["ssim"] = float("nan")
        self.assertEqual(self.result()["status"], "FAIL_CORRECTNESS")
