"""The G1.1b gates use pooled SSE and retain failed controls."""
import unittest

from g1_layers import gain, pool, summary


class LayerTests(unittest.TestCase):
    def test_no_gain_for_two_perfect_predictions(self):
        self.assertEqual(gain(0, 0), "")
        self.assertEqual(gain(0, 3), "-inf")
        self.assertEqual(gain(3, 0), "inf")

    def test_pool_counts_sites_and_error_energy(self):
        row = dict(case="Main", split=1, single=20, selected=2, cancel=4,
                   tp=90, fp=1, fn=0, min_corr=.95, weight_error=.02)
        result = pool([row, dict(row, single=1, selected=1, tp=0, fp=0, fn=1)])
        self.assertEqual(result[1], "0.989011")
        self.assertEqual(result[4], gain(21, 3))
        self.assertEqual(result[-1], "pass")
        self.assertEqual(pool([dict(row, min_corr=.89)])[-1], "fail")
        self.assertEqual(pool([dict(row, case="Same")])[-1], "fail")
        self.assertEqual(pool([dict(row, case="Weak")])[-1], "")

    def test_invalid_selection_or_incomplete_panel(self):
        with self.assertRaisesRegex(ValueError, "selection"):
            list(summary(b"split,selected,single\n0,3,4\n", 1))
        with self.assertRaisesRegex(ValueError, "groups"):
            list(summary(b"", 1))
