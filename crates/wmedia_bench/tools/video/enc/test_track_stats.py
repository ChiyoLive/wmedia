"""Committed frame and credit counters."""
from fractions import Fraction
import unittest

import track_stats


class Replay(unittest.TestCase):
    def test_block_maps_count_cropped_edges_and_ignore_demux_probe(self):
        prefix = "[h264 @ 0x123] "
        args = 18, 30, 2
        log = "\n".join(prefix + r for r in [
            "New frame, type: I", "New frame, type: I", "     0       16",
            "   0 I  i  ", "  16 i  i  ", "New frame, type: P",
            "   0 S  >+ ", "  16 I  S  ",
        ])
        self.assertEqual(track_stats.block_modes(log, *args), [
            dict(kind="I", blocks=4, skips=0, intra=4),
            dict(kind="P", blocks=4, skips=2, intra=1),
        ])
        for bad in [log[:-1], log.replace("type: I", "type: P"), log.replace(">+", "X+"), log.replace("16 I", "32 I"),
                    log.replace("type: P", "type: B"), ""]:
            with self.assertRaises(ValueError):
                track_stats.block_modes(bad, *args)

    def test_diagnostic_packet_accounting(self):
        fps = Fraction(30000, 1001)
        self.assertEqual(list(track_stats.credits([1, 149, 5], 1192, fps)), [1184, 0, 0])
        log = "picture,0,0,I,27,31,1,256,12,0,12,10,0,0,0,0,0,24000,0,0,200"
        self.assertEqual(next(track_stats.pictures(log, 64, 48))["retries"], 1)
        with self.assertRaises(ValueError):
            list(track_stats.pictures(log, 80, 48))
        with self.assertRaises(ValueError):
            list(track_stats.pictures(log.replace("24000", "2400000"), 64, 48))
