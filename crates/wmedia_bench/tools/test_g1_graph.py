"""G1.2a recovery and prediction have independent gates."""
import unittest

from g1_graph import ORIGINAL, ADDITIONAL, PREDICTORS, check_prediction, decision, score, summarize


def row(**changes):
    sample = dict.fromkeys(PREDICTORS, 4)
    sample.update(frames=8, tp=9, fp=1, fn=1, single_tp=0, single_fp=0, single_fn=0,
                  eligible=10, substitutes=9, returns=5, recovered=4, base=4, extended=3,
                  base_best=2, best=1, chosen=1, worse=0)
    sample.update(changes)
    return sample


class GraphTests(unittest.TestCase):
    def test_scene_gates(self):
        self.assertEqual(score("Reveal", [row()])[-1], "pass")
        self.assertEqual(score("Reveal", [row(recovered=3)])[-1], "fail")
        self.assertEqual(score("Repeat", [row(substitutes=8)])[-1], "fail")
        self.assertEqual(score("Noise", [row(tp=0, fp=35)])[-1], "fail")
        self.assertEqual(score("Noise", [row(tp=0, fp=0, fn=0)])[1], "")
        self.assertEqual(score("ZoomTurn", [row()])[-1], "")

    def test_nested_minimum_and_missing_samples(self):
        with self.assertRaises(ValueError):
            check_prediction(row(best=3))
        with self.assertRaises(ValueError):
            list(summarize(b"", 1))

    def test_require_both_more_wins_and_lower_mean(self):
        rows = [row(clip=name, extended=3 if i < 5 else 4)
                for i, name in enumerate(ORIGINAL + ADDITIONAL)]
        self.assertEqual(list(decision(rows))[-1][-1], "pass")
        rows[-1]["extended"] = 10
        self.assertEqual(list(decision(rows))[-1][-1], "fail")
        rows[-1]["extended"] = rows[4]["extended"] = 4
        self.assertEqual(list(decision(rows))[-1][-1], "fail")
        with self.assertRaises(ValueError):
            list(decision(rows[:-1]))
