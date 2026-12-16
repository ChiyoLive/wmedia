"""Check the additional reconstruction controls independently of local media."""
import unittest

from gte_report import CLIPS, decision, predict
from tpl import BASELINES, MODELS, join


class TplTests(unittest.TestCase):
    def test_join_checks_identity_and_preview_coverage(self):
        probe = dict(clip="a", pts="8", block="4", refs="1")
        row = dict(clip="a", pts="8", block="4", local="30", links="1",
                   tiles="8", delta_sse="-1", delta_bits="4")
        join([probe], [row])
        self.assertEqual((probe["delta_sse"], probe["delta_bits"]), (-1, 4))
        for rows in ([], [row, row], [dict(row, pts="9")], [dict(row, links="0")],
                     [dict(row, local="0")], [dict(row, tiles="17")],
                     [row, dict(row, clip="b")]):
            with self.subTest(rows=rows), self.assertRaises(ValueError):
                join([probe], rows)

    def test_excluded_work_outcomes_do_not_enter_predictions(self):
        labels = [dict(clip=c, mbtree=i, refs=i % 2, duration=1, max_distance=2,
                       local=i*i, delta_sse=i-42, delta_bits=i % 5, net=i)
                  for c in CLIPS for i in range(128)]

        def predictions():
            predict(labels, MODELS)
            return [(r["D"], r["T"]) for r in labels[:128]]

        before = predictions()
        for row in labels[:128]:
            row.update(net=-1, dependent=10, actual=33)
        self.assertEqual(predictions(), before)

    def test_must_strictly_beat_local_error(self):
        rows = [dict(clip=c, A=1, count=0, B=1, D=2, T=2, oracle=5) for c in CLIPS]
        self.assertFalse(decision(rows, "T", BASELINES)["advance"])
        for r in rows[:3]:
            r["T"] += 1
        self.assertTrue(decision(rows, "T", BASELINES)["advance"])
        rows[-1]["D"] = 5
        self.assertFalse(decision(rows, "T", BASELINES)["advance"])
