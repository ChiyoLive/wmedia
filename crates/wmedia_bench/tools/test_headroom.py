"""Headroom is a time ratio, with the reference held fixed for each repeat."""
import unittest

import headroom


class Headroom(unittest.TestCase):
    def test_relative_only(self):
        self.assertEqual(headroom.margin(dict(fps=22.5, ref_fps=20)), (0.25, 18, "relative"))
        self.assertEqual(headroom.margin(dict(fps=90, ref_fps=100)), (0, 90, "relative"))
        self.assertEqual(headroom.margin(dict(fps=90, ref_fps=200))[0], -0.5)

    def test_repeat_can_be_faster_but_more_restrictive(self):
        key = ("live", "mock", 1000000)
        first = {key: dict(fps=90, ref_fps=50, repeat_recommended=0, relative_percent=180)}
        repeat = {key: dict(fps=95, ref_fps=110)}
        row, = headroom.points(first, repeat)
        self.assertEqual(row[7:9], ["repeat", "relative"])
        self.assertAlmostEqual(row[-1], 100 * (95 / 99 - 1))
        with self.assertRaises(ValueError):
            list(headroom.points(first, {}))
        with self.assertRaises(ValueError):
            list(headroom.points(first, {**repeat, ("live", "other", 1000000): repeat[key]}))

    def test_preserve_an_extra_repeat_and_its_miss(self):
        first = {("live", "mock", pt): dict(fps=speed, ref_fps=100, repeat_recommended=0,
                                              relative_percent=speed) for pt, speed in [(1, 105), (2, 111)]}
        repeats = {k: dict(fps=110 if k[2] == 1 else 85, ref_fps=100) for k in first}
        a, b = list(headroom.points(first, repeats))
        self.assertEqual((a[7], b[7]), ("first", "repeat"))
        self.assertLess(b[-1], 0)
