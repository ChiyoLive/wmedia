"""Release order and buffering are separate from wall-clock process speed."""
import json
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import live_delay


class LiveDelay(unittest.TestCase):
    def test_frame_records_survive_interleaved_scene_cut_prefixes(self):
        records = (b"x264 [debug]: frame=  89 QP=14.08 NAL=0 Slice:B Poc:28\n"
                   b"x264 [debug]: x264 [debug]: frame=  90 QP=12.85 NAL=2 Slice:P Poc:36\n"
                   b"scene cut at 102 Icost:212991 Pcost:196330\n"
                   b"x264 [debug]: x264 [debug]: scene cut at 110 Icost:91772 Pcost:30023\n"
                   b"frame=  91 QP=9.91 NAL=3 Slice:I Poc:0\n"
                   b"x264 [warning]: frame= 92 QP=0 (diagnostic)\n")
        self.assertEqual(live_delay.EVENT.findall(records), [b"89", b"90", b"91"])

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
