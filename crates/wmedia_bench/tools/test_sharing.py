"""GTE-3 controls, list direction, and exclusions."""
import unittest

from gte_report import CLIPS, decision, predict
from sharing import CONTROLS, MODELS, coverage, gains, summarize


class SharingTests(unittest.TestCase):
    def test_gains_preserve_overhead_and_negative_results(self):
        row = dict(qp="24", price_q8="3584", past_bits="96", past_sse="1990",
                   future_bits="80", future_sse="2010", both_bits="88", both_sse="2000")
        self.assertEqual(gains(row, 24), dict(net=102, add_past=-102, over_best=-102))
        with self.assertRaises(ValueError):
            gains(row, 25)
        with self.assertRaises(ValueError):
            gains(dict(row, both_bits="89"), 24)

    def test_reordered_anchor_counts_displayed_prefix(self):
        # The reordered B at 339 is part of the prefix through 340.
        rows = [dict(pts="340", idr="300", preview="9")] * 16
        self.assertEqual(list(coverage(rows)), [("340", 43*34)])
        with self.assertRaises(ValueError):
            list(coverage([dict(rows[0], preview="1")]))

    def test_new_labels_stay_out_of_excluded_work_predictions(self):
        data = [dict(clip=c, block=str(i), pts=str(i//16), refs=i%2, mbtree=i,
                     duration=1, max_distance=0, local=3, delta_sse=i, delta_bits=i%3,
                     past_sad=i, future_sad=10, blend_sad=i//2, target=24, sad=i//2,
                     correlation=(i%3)-1, net=i, add_past=0, over_best=0)
                for c in CLIPS for i in range(128)]
        predict(data, MODELS)
        before = [(r["T"], r["S"], r["G"]) for r in data[:128]]
        for r in data[:128]:
            r.update(net=-7, add_past=2000, over_best=-7)
        predict(data, MODELS)
        self.assertEqual(before, [(r["T"], r["S"], r["G"]) for r in data[:128]])
        windows, scores, subsets = summarize(data)
        self.assertEqual(len(windows), 32)
        self.assertEqual(scores[0]["mean"], -7)
        self.assertEqual(subsets[1]["probes"], 64)
        self.assertEqual(subsets[1]["net_negative"], 64)

    def test_g_must_beat_raw_sad_and_mean(self):
        rows = [dict(clip=c, mean=2, A=1, T=1, sad=3, S=2, G=4, oracle=5) for c in CLIPS]
        self.assertTrue(decision(rows, "G", CONTROLS)["advance"])
        rows[0]["sad"] = rows[1]["mean"] = 4
        self.assertFalse(decision(rows, "G", CONTROLS)["advance"])
