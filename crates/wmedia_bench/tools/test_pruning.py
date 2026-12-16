"""Check GTE-5 measurement pairing, strict speed gate and exactness evidence."""
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest

from pruning import RESULTS, audit, decide, read, report, save, scores


class PruningTests(unittest.TestCase):
    def test_archive(self):
        report(RESULTS)

    def test_gate(self):
        def passes(wall, cpu=1):
            return decide([dict(wall_fps_ratio=x, cpu_s_per_s_ratio=cpu)
                           for x in wall])["repeat"]

        self.assertTrue(passes([1.01]*4))
        self.assertTrue(passes([1.02, 1.02, 1.02, 0.99]))
        self.assertFalse(passes([1.10, 1.10, 1, 1]))
        self.assertFalse(passes([1.009]*4))
        self.assertFalse(passes([1.02]*4, 1.001))

    def test_median_of_paired_ratios(self):
        timing, counts = audit(RESULTS)
        for i, base in enumerate([10, 10, 100, 100]):
            timing["exvs", str(i), "C"]["wall_fps"] = base
            timing["exvs", str(i), "P"]["wall_fps"] = 20
        self.assertAlmostEqual(next(scores(timing, counts))["wall_fps_ratio"], 1.1)

    def test_audit_rejects_invalid_evidence(self):
        with TemporaryDirectory() as tmp:
            folder = Path(tmp)
            for file in ("runs.csv", "counts.csv", "timing.csv"):
                save(folder / file, read(RESULTS / file))
            for file, key in (("timing.csv", "pair"), ("timing.csv", "sha256"),
                              ("timing.csv", "wall_fps"), ("runs.csv", "decoded_sha256"),
                              ("counts.csv", "full"), ("counts.csv", "step")):
                with self.subTest(file=file, key=key):
                    rows = read(RESULTS / file)
                    rows[0][key] = "-1"
                    save(folder / file, rows)
                    with self.assertRaises(ValueError):
                        audit(folder)
                    save(folder / file, read(RESULTS / file))
