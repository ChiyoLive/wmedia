"""Committed frame and credit counters."""
from fractions import Fraction
import unittest

import track_stats


class Replay(unittest.TestCase):
    def test_diagnostic_packet_accounting(self):
        fps = Fraction(30000, 1001)
        self.assertEqual(list(track_stats.credits([1, 149, 5], 1192, fps)), [1184, 0, 0])
        log = "picture,0,0,I,27,31,1,256,12,0,12,10,0,0,0,0,0,24000,0,0,200"
        self.assertEqual(next(track_stats.pictures(log, 64, 48))["retries"], 1)
        with self.assertRaises(ValueError):
            list(track_stats.pictures(log, 80, 48))
        with self.assertRaises(ValueError):
            list(track_stats.pictures(log.replace("24000", "2400000"), 64, 48))
