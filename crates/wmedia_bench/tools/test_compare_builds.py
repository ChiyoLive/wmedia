"""Frozen regression coverage and timing order for bit-exact optimizations."""
from contextlib import redirect_stdout
import csv
from io import StringIO
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare_builds as compare


class CompareBuildsTests(unittest.TestCase):
    def test_ladder_includes_cropped_720p_in_the_lower_rate_group(self):
        for height in (716, 720):
            self.assertEqual(compare.ladder("live", height),
                             [1_000_000, 2_000_000, 4_000_000, 8_000_000])
        self.assertEqual(compare.ladder("live", 1080),
                         [2_000_000, 4_000_000, 8_000_000, 16_000_000])
        self.assertEqual(compare.ladder("recording", 716), [22, 27, 32, 37])

    def test_quality_control_requires_all_24_unique_points_per_track(self):
        for mode, path in compare.QUALITY.items():
            with path.open() as file:
                rows = [r for r in csv.DictReader(file) if r["side"] == "wmedia"]
            self.assertEqual(len(compare.verified(mode, rows)), 24)
            for invalid in [rows[1:], rows + rows[:1], [dict(rows[0], sha256=""), *rows[1:]]]:
                with self.assertRaises(ValueError):
                    compare.verified(mode, invalid)

    def test_alternates_builds_and_rejects_a_changed_packet_stream(self):
        with TemporaryDirectory() as tmp, patch.dict(os.environ, {"WMEDIA_CORPUS_DIR": tmp}, clear=True):
            a, b = (Path(tmp) / name for name in ["old", "new"])
            a.touch()
            b.touch()
            clips = [(Path(name + ".yuv"), 1280, 720, 60, 120) if name.endswith("720")
                     else (Path(name + ".yuv"), 1920, 1080, 60, 120)
                     for name in sorted(compare.CLIPS)]
            with compare.QUALITY["live"].open() as file:
                hashes = compare.verified("live", csv.DictReader(file))
            builds = []

            def measure(args, src, height, point, ours, pair, **kwargs):
                builds.append(args.encoder)
                self.assertEqual(os.environ["WMEDIA_BENCH_VBV_SKIP"], "25,46,96")
                return ["live", src.stem, point, "wmedia", pair, *([1] * 12),
                        hashes[src.stem, point]]

            with (patch("sys.argv", ["compare", str(a), str(b), "--mode", "live"]),
                  patch.object(compare.tracks, "locked_inputs", return_value=clips),
                  patch.object(compare.tracks, "measure", side_effect=measure),
                  redirect_stdout(StringIO()) as output):
                compare.main()
                self.assertEqual(builds, [a, b, b, a, a, b] * 6)
                self.assertEqual(len(output.getvalue().splitlines()), 37)
                hashes = dict.fromkeys(hashes, "bad stream")
                with self.assertRaisesRegex(ValueError, "stream mismatch"):
                    compare.main()
                self.assertNotIn("WMEDIA_BENCH_VBV_SKIP", os.environ)
