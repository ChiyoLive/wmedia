"""Regression checks for GTE-6 controls, matched outcomes and the Live decision."""
import unittest

import joint
import joint_estimate
import joint_live as live


class ReplayTests(unittest.TestCase):
    def test_replay_archive(self):
        joint.report(joint.RESULTS)
        estimates = list(joint_estimate.score(joint.RESULTS))
        self.assertEqual(len(estimates), 32*4*6)
        self.assertEqual(len(list(joint_estimate.summarize(estimates))), 24)

    def test_joint_can_reverse_a_p_loss(self):
        base = dict(price_q8="256", p_bits="80", p_sse="20", b_bits="80", b_sse="20")
        fine = dict(p_bits="96", p_sse="10", b_bits="72", b_sse="18")
        pair = joint.pair(base, fine)
        self.assertEqual((pair["p_delta"], pair["b_delta"]), (6, -10))
        self.assertEqual((pair["local"], pair["half"], pair["joint"]), (0, 0, 1))
        self.assertEqual((pair["gain"], pair["half_gain"]), (4, 0))
        self.assertEqual(joint.pair(base, dict(fine, b_sse="22"))["joint"], 0)

    def test_preview_cannot_see_b_outcome(self):
        base = dict(p_sse="20", z_q8="600", t_q8="700", edge_q8="600", texture_q8="600")
        fine = dict(p_sse="18", z_q8="350", t_q8="400", edge_q8="344", texture_q8="343")
        window = dict(clip="a", pts="1", policy="C", p_delta=1)
        def choices(delta):
            return list(joint_estimate.choose(base, fine, dict(window, b_delta=delta)))
        win, loss = choices(-5), choices(2)
        self.assertEqual([r["finer"] for r in win], [0, 0, 0, 1, 0, 1])
        self.assertEqual([r["finer"] for r in win], [r["finer"] for r in loss])
        self.assertEqual((win[-1]["gain"], loss[-1]["gain"]), (4, -3))

    def test_single_probe_needs_matching_control_and_strict_local_win(self):
        old = dict(clip="a", pts="1", block="3", qp="20", price_q8="256",
                   both_bits="80", both_sse="4", past_bits="72", past_sse="3",
                   future_bits="80", future_sse="7")
        sample = dict(base_bits="80", base_sse="4", d_bits="80", d_sse="4",
                      base_q16="9", past_q16="9", future_q16="9", blend_q16="12")
        self.assertEqual(joint.direction(sample, old)["over_best"], -9)
        for edit in (dict(base_sse="3"), dict(d_bits="72"), dict(base_q16="7")):
            with self.assertRaises(ValueError):
                joint.direction(dict(sample, **edit), old)
        # A better isolated candidate can make later blocks cost more.
        changed = joint.direction(dict(sample, d_bits="88", future_q16="7"), old)
        self.assertEqual(changed["gain"], -8)


class LiveTests(unittest.TestCase):
    def test_live_stream_identity_and_scheduling(self):
        quality = live.read(live.RESULTS / "quality.csv")
        timed = live.read(live.RESULTS / "timing.csv")
        index = live.verified(quality)
        self.assertEqual(len(list(live.speed_scores(timed, index))), 32)
        with self.assertRaises(ValueError):
            list(live.speed_scores(timed[::-1], index))
        timed[0]["sha256"] = "0"*64
        with self.assertRaises(ValueError):
            list(live.speed_scores(timed, index))
        with self.assertRaises(ValueError):
            live.verified(quality[1:])

    def test_reverse_orders_and_independent_switches(self):
        for n in range(4):
            a, b = live.orders(n)
            self.assertEqual(a, b[::-1])
            self.assertCountEqual(a, live.ARMS)
        self.assertEqual(live.tuning("C"), {})
        self.assertEqual(live.tuning("QSD"), live.tuning("Q") | live.tuning("S") | live.tuning("D"))

    def test_interaction_and_missing_parent(self):
        rows = {a: dict.fromkeys(live.METRICS, len(a)) for a in live.ARMS[1:]}
        rows["QS"]["ssim"] = 3
        rows["Q"]["psnr"] = None
        live.effects(rows)
        self.assertEqual(rows["QS"]["effect_ssim"], 1)
        self.assertEqual(rows["QSD"]["effect_ssim"], -1)
        self.assertIsNone(rows["QSD"]["effect_psnr"])
        self.assertEqual(rows["SD"]["effect_psnr"], 0)

    def test_missing_grid_fails_even_with_supplement(self):
        quality = [dict(policy=p, grid=g, psnr=1, ssim=-1, vmaf=-1)
                   for p in live.ARMS[1:] for g in ["primary"]*4+["diagnostic"]]
        timing = [dict(policy=p, wall_fps_ratio=.95) for p in live.ARMS[1:]]
        self.assertTrue(all(r["repeat"] for r in live.decision(quality, timing)))
        quality[0]["vmaf"] = None
        first = next(live.decision(quality, timing))
        self.assertEqual(first["valid"], 3)
        self.assertIsNone(first["psnr"])
        self.assertFalse(first["repeat"])
        with self.assertRaises(ValueError):
            live.verified([])
