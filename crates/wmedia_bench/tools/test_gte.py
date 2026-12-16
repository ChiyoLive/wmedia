"""Offline checks of GTE-1 scoring, sampling and generalization controls."""
import unittest

from gte_report import CLIPS, decision, label, predict, ridge, spearman, top


class GteTests(unittest.TestCase):
    def test_control_price_and_reordered_dependent(self):
        control = [dict(pts=str(pts), qp="24", initial="20", bits="80") for pts in (2, 1)]
        common = dict(price_q8="3584", base_bits="80", base_sse="2000", past="0", changed="1")
        rows = [dict(common, decode="0", pts="2", qp="24", initial="20", kind="P",
                     future="", actual="23", trial_bits="88", trial_sse="1900"),
                dict(common, decode="1", pts="1", qp="24", initial="20", kind="B",
                     future="2", actual="", trial_bits="72", trial_sse="1990")]
        sample = dict(pts="2", decode="0", stop_decode="2")
        result = label(sample, rows, control, [100, 100], 60)
        self.assertEqual((result["current"], result["dependent"], result["net"]), (-12, 122, 110))
        self.assertEqual(result["min_credit"], 12)
        with self.assertRaisesRegex(ValueError, "coverage"):
            label(sample, rows[:1], control, [100, 100], 60)
        rows[1]["qp"] = "25"
        with self.assertRaisesRegex(ValueError, "control"):
            label(sample, rows, control, [100, 100], 60)

    def test_ridge_standardization_and_penalty(self):
        # z is constant, x becomes +/-1 and y has mean 5.
        data = [dict(x=2, z=2, net=3), dict(x=8, z=2, net=7)]
        model, _ = ridge(data, ["x", "z"])
        self.assertAlmostEqual(model(dict(x=5, z=0)), 5)
        self.assertAlmostEqual(model(dict(x=8, z=0)), 5 + 2/1.01)
        model, _ = ridge(data, ["x", "x"])
        self.assertAlmostEqual(model(dict(x=8)), 5 + 4/2.01)

    def test_excluded_work_cannot_affect_its_predictions(self):
        labels = [dict(clip=c, mbtree=i, refs=i//2, duration=1, max_distance=2, hull=3, net=i)
                  for c in CLIPS for i in range(128)]
        predict(labels)
        scores = [(r["B"], r["C"]) for r in labels[:128]]
        for r in labels[:128]:
            r["net"] += 10000
        predict(labels)
        self.assertEqual(scores, [(r["B"], r["C"]) for r in labels[:128]])

    def test_ties_and_constant_ranks(self):
        rows = [dict(block=str(i), net=i, B=1, C=-i) for i in (4, 1, 3, 2, 10)]
        self.assertIsNone(spearman(rows, "B"))
        self.assertAlmostEqual(spearman(rows, "C"), -1)
        self.assertEqual([r["net"] for r in top(rows, "B")], [1, 2, 3, 4])

    def test_requires_three_strict_wins_and_a_positive_mean_win(self):
        rows = [dict(clip=c, A=1, count=-1, B=0, C=2, oracle=10) for c in CLIPS]
        rows[-1]["C"] = -9
        self.assertFalse(decision(rows)["advance"])
        rows[-1]["C"] = 0
        self.assertTrue(decision(rows)["advance"])
        rows[-2]["C"] = 1
        self.assertFalse(decision(rows)["advance"])
        rows[-2]["C"] = 2
        rows[0]["count"] = 2
        self.assertFalse(decision(rows)["advance"])
