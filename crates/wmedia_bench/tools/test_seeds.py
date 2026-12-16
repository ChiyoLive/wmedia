"""Offline invariants for GTE-4 integer search and its fixed decision rule."""
import unittest

from seeds import POLICIES, aggregate, bounds, clears, positions, summarize, verify_sample


def observation():
    row = dict(block="0", target="23", reference="8", early="0", difficult="1",
               legal=str(49**2), oracle="8", search_ns="9", exhaustive_ns="90")
    for p in POLICIES:
        for key, value in dict(seed="", offered="0", visits="24", x="0", y="0", cost="10").items():
            row[f"{p}_{key}"] = value
    return row


class SeedTests(unittest.TestCase):
    def test_spaced_panel_and_coded_bottom_edge(self):
        fixed = set(range(0, 16*64, 64))
        sample = positions(fixed)
        self.assertEqual(len(sample), 144)
        self.assertEqual(sample, sorted(set(sample)))
        self.assertTrue(fixed.issubset(sample))
        self.assertEqual(bounds(120*67-1), [(-48, 0), (-48, 16)])

    def test_reject_bad_budget_fallback_or_winner(self):
        row = observation()
        verify_sample(row, 0, "8", {0: "23"})
        for change in (dict(M_visits="23"), dict(L_cost="9"), dict(L_cost="7"),
                       dict(T_offered="1", T_seed="-1 0"), dict(G_x="49"),
                       dict(legal="9409"), dict(early="1")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                verify_sample(dict(row, **change), 0, "8", {0: "23"})

    def test_hit_ties_skip_exclusion_and_equal_anchor_weight(self):
        base = observation()
        hit = dict(base, L_seed="2 1", L_offered="1", L_cost="8", L_x="2", L_y="1")
        a = summarize([hit, dict(early="1")])
        b = summarize([base]*3)
        score = aggregate([a, b])
        self.assertEqual((score["searched"], score["early"]), (4, 1))
        self.assertEqual((score["L_hit"], score["L_gap"]), (0.5, 1))
        self.assertTrue(clears(score))
        self.assertFalse(clears(dict(score, T_hit=0.5)))
        self.assertFalse(clears(dict(score, M_gap=0.5)))
