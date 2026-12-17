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

    def result(self):
        processes = [[dict(mode=m, clip=c, point=str(p), side="wmedia", late=60) for m, c, p in rows]
                     for rows in (self.first, self.repeat)]
        row, = scorecard.score(["live"], {"demo": self.meta}, self.quality, [self.curve],
                               self.first, self.repeat, processes)
        return dict(zip(scorecard.FIELDS, row, strict=True))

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
