"""GTE-6.1 accounting tests. No external clips, encoder or BD-rate binary required."""
import unittest
from unittest.mock import patch

import topology as t


class TopologyTests(unittest.TestCase):
    def test_preview_needs_two_changes_and_a_strict_win(self):
        row = dict(left="1", right="1", pp="11", bp="10")
        self.assertTrue(t.prefers_bp(row))
        for edit in (dict(left="0"), dict(right="0"), dict(bp="11")):
            self.assertFalse(t.prefers_bp(dict(row, **edit)))

    def test_matched_prefixes(self):
        t.verify_table(t.RESULTS / "pair_scores.csv", t.pair_scores(t.RESULTS), False)

    def test_retry_keeps_the_packet_budget(self):
        run, = t.read(t.RESULTS / "retry_runs.csv")
        quality, = [r for r in t.read(t.RESULTS / "recovery.csv")
                    if r["policy"] == "retry" and r["clip"] == "exvs" and r["point"] == "2000000"]
        gates, attempts, packets = (t.trace_rows(t.RESULTS, "retry", k, False)["exvs", "2000000"]
                                    for k in ("gates", "attempts", "packets"))

        def report():
            return t.audit_run("retry", run, gates, attempts, packets, quality)

        self.assertEqual(report()["accepted"], 120)
        retry = [a for a in attempts if a["pts"] == "31"][-1]
        for record, edit in ((retry, dict(credit="2000000")), (retry, dict(qp="50")),
                             (packets[31], dict(dts="31")), (gates[60], dict(idr="0"))):
            with self.subTest(edit=edit), patch.dict(record, edit), self.assertRaises(ValueError):
                report()


if __name__ == "__main__":
    unittest.main()
