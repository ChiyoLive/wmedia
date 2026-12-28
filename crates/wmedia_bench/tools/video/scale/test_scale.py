"""Offline checks for candidate isolation, diagnostics and earlier scalar histories."""
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import scale
from record_fixtures import version


class ScaleTests(unittest.TestCase):
    def setUp(self):
        self.enterContext(patch.object(scale.process, "machine", return_value="test CPU"))

    def rows(self, reference, candidate=False):
        protocol = ("scale/v1/generated-1080p" if reference == "scalar" else
                    "scale/v2/libyuv@" + "a" * 64)
        if reference == "portable":
            protocol = scale.PORTABLE
        names = ["wmedia", reference]
        if candidate:
            protocol += "/candidates/yuv-X+pic-scale-Y"
            names.append("yuv")
        rows = []
        for name in names:
            metrics = dict.fromkeys(scale.expected("rgba-i420", name), 0)
            metrics["fps"] = {"wmedia": 9, "yuv": 8}.get(name, 10)
            rows.extend(scale.RECORDS.rows(SimpleNamespace(rounds=3), version() | {name: "1"}, metrics,
                                           protocol=protocol, backend=name, case="rgba-i420", frames="30"))
        return rows

    def test_portable_reference_is_not_a_scalar_history(self):
        rows = self.rows("portable")
        self.assertIn("portable", scale.table(rows))
        self.assertNotIn("scalar", scale.table(rows))
        for row in rows:
            row["protocol"] = scale.SCALAR
        with self.assertRaisesRegex(ValueError, "backend"):
            scale.table(rows)
        with self.assertRaisesRegex(ValueError, "historical"):
            scale.measure(SimpleNamespace(frames=1, action="speed", reference="scalar"))

    def test_native_histories_keep_their_error_baseline(self):
        old = self.rows("libyuv", True)
        new = [dict(r, protocol=r["protocol"].replace("v2/", "v3/")) for r in old]
        self.assertEqual(len(scale.RECORDS.points(old + new)), 4)

    def test_candidate_never_becomes_reference(self):
        rows = self.rows("libyuv", True)
        for order in [rows, list(reversed(rows))]:
            points = scale.RECORDS.points(order)
            self.assertEqual({k[-1]: (a["fps"], b["fps"]) for k, (a, b) in points.items()},
                             {"wmedia": (9, 10), "yuv": (8, 10)})
        for name in ("libyuv", "yuv"):
            with self.assertRaises(ValueError):
                scale.table([r for r in rows if r["backend"] != name])
        with self.assertRaises(ValueError):
            scale.table(rows[:-1])

    def test_preserve_v1_and_separate_versions(self):
        rows = [r for r in self.rows("scalar") if r["metric"] not in scale.ERRORS]
        self.assertIn("scalar", scale.table(rows))
        self.assertNotIn("libyuv", scale.table(rows))
        native = self.rows("libyuv")
        self.assertFalse(scale.RECORDS.points(rows).keys() & scale.RECORDS.points(native).keys())
        native[0]["protocol"] += "x"
        with self.assertRaises(ValueError):
            scale.table(native)

    def test_different_sampling_is_diagnostic_even_if_fast(self):
        sample = dict(max_error=0, allocations=0, fps=90)
        ref = dict(max_error=0, fps=100)
        self.assertEqual(scale.status("rgba-i420", sample, ref), ">=90%")
        self.assertEqual(scale.status("rgba-i420", sample | {"fps": 89}, ref), "<90%")
        self.assertEqual(scale.status("nv12-rgba", sample, ref), "different-filter")
        self.assertEqual(scale.status("i420-half", sample | {"max_error": 73}, ref), "different-filter")
        self.assertEqual(scale.status("i420-half", sample | {"allocations": 1}, ref), "allocations")

    def test_check_layout_before_timing(self):
        for error in ("changed=1", "fps=nan"):
            with patch.object(scale.records, "output", return_value=(
                    "fps=100\nframe_us=10000\nchanged=0\nmax_error=1\nmae=0\n" + error)):
                with self.assertRaises(ValueError):
                    scale.trial("bin", "nv12-i420", 1, "libyuv", "native")
