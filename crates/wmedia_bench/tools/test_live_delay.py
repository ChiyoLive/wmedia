"""Release order and buffering are separate from wall-clock process speed."""
import json
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import live_delay


class LiveDelay(unittest.TestCase):
    def test_reorder_and_drain(self):
        self.assertEqual(live_delay.peak([0, 1, 2], [1, 2, 3]), (0, 1))
        # The future anchor at PTS 2 is emitted before PTS 1.
        rows = [dict(frame=i, pts=p, in_flight=n) for i, (p, n)
                in enumerate([(0, 2), (2, 2), (1, 2), (3, 1)])]
        self.assertEqual(live_delay.candidate_delay(rows), (2, 2))
        rows[2]["pts"] = 2
        with self.assertRaises(ValueError):
            live_delay.candidate_delay(rows)

    def test_invalid_admission_or_drain(self):
        for pts, sent in [([], []), ([0, 1], [1]), ([1, 0], [1, 2]), ([0, 1], [2, 3]),
                          ([0, 1, 2], [3, 2, 3]), ([0, 1, 2], [2, 2, 2])]:
            with self.assertRaises(ValueError):
                live_delay.peak(pts, sent)

    def test_inverse_permutation_and_duplicate_positions(self):
        def verify(positions):
            probe = SimpleNamespace(stdout=json.dumps({"frames": [{"pkt_pos": p} for p in positions]}),
                                    stderr="")
            with patch.object(live_delay.subprocess, "run", return_value=probe):
                return live_delay.presentation_order(Path("sample"), 4)

        self.assertEqual(verify([0, 40, 60, 20]), [0, 3, 1, 2])
        for broken in [[0, 20, 20, 40], [0, 20, 40], [0, 20, -1, 60]]:
            with self.assertRaises(ValueError):
                verify(broken)
