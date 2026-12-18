"""Headroom is a time ratio, with the reference held fixed for each repeat."""
import unittest

import headroom


class Headroom(unittest.TestCase):
    def test_absolute_or_relative(self):
        self.assertEqual(headroom.margin(dict(fps=75, ref_fps=50)), (0.25, 60, "absolute"))
        self.assertEqual(headroom.margin(dict(fps=95, ref_fps=100)), (0, 95, "relative"))
        self.assertAlmostEqual(headroom.margin(dict(fps=90, ref_fps=200))[0], -100/190)

    def test_repeat_can_be_faster_but_more_restrictive(self):
        key = ("live", "mock", 1000000)
        first = {key: dict(fps=90, ref_fps=50, repeat_recommended=0, relative_percent=180)}
        repeat = {key: dict(fps=95, ref_fps=110)}
        row, = headroom.points(first, repeat)
        self.assertEqual(row[7:9], ["repeat", "relative"])
        self.assertAlmostEqual(row[-1], 100 * (95 / 104.5 - 1))
        with self.assertRaises(ValueError):
            list(headroom.points(first, {}))
