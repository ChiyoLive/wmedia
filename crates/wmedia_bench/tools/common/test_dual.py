"""The two controls share one candidate measurement. No pair may stand in for the other."""
from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import dual
import records
from record_fixtures import native_identity, version

TABLE = records.Records("decoder", ("decoder", "version", "stream_id", "stream_sha256", "threads"),
                        ("stream_id", "stream_sha256", "threads"),
                        {"fps": "1/s", "cpu": "ms/frame", "memory": "MiB"})


class DualTests(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.args = SimpleNamespace(action="speed", reference=None, rounds=3, machine="cpu", save=False, threads=[1],
                                    require_target=False, results=Path(tmp.name) / "record.csv", csv=None)
        dual.validate(self.args)
        self.out = StringIO()
        self.enterContext(redirect_stdout(self.out))
        self.enterContext(patch.object(records.process, "machine", return_value="cpu"))

    def rows(self, speeds=(90, 100, 80), run="1", stream="a", threads="1", build="native"):
        about = version(run) | {"libvpx": "libvpx v1"}
        identity = native_identity(about["libvpx"], build)
        return [r for side, fps in zip(("wmedia", "libvpx", "ffmpeg"), speeds, strict=True)
                for r in TABLE.rows(self.args, about, dict(fps=fps, cpu=5, memory=10),
                                    decoder=side, stream_id=stream, stream_sha256="c" * 64, threads=threads,
                                    protocol=f"vp8/both/x1/60Hz/{identity}")]

    def report(self, inputs=None):
        return dual.report(self.args, TABLE, "libvpx", lambda _: True, inputs)

    def test_rotations(self):
        calls = []
        trials = dual.trials({name: lambda name=name: calls.append(name) or len(calls) for name in "wnf"}, 3)
        self.assertEqual("".join(calls), "wnfnfwfwn")
        self.assertEqual(trials, {"w": [1, 6, 8], "n": [2, 4, 9], "f": [3, 5, 7]})
        self.args.rounds = 4
        self.assertRaisesRegex(ValueError, "rotations", dual.validate, self.args)
        self.args.reference, self.args.require_target = "ffmpeg", True
        self.assertRaisesRegex(ValueError, "both", dual.validate, self.args)

    def test_every_input_needs_both_controls_before_rounding(self):
        self.args.require_target = True
        self.assertTrue(dual.finish(self.args, TABLE, self.rows(), "libvpx"))
        for speeds in ((89.9999999, 100, 50), (89.9999999, 50, 100)):
            rows = self.rows(speeds) + self.rows((999, 100, 100), stream="b")
            self.assertFalse(dual.finish(self.args, TABLE, rows, "libvpx"))
        self.assertIn("1 of 2", self.out.getvalue())
        self.assertRaisesRegex(ValueError, "dual run", TABLE.points, self.rows())

    def test_partial_mismatched_and_duplicate_points_never_save(self):
        self.args.save = True
        rows = self.rows()
        for bad in (rows[3:], rows[:3] + rows[6:], rows[:-3], rows[:-1], rows + rows[:1],
                    [(r | {"platform": "other"}) if r["decoder"] == "ffmpeg" else r for r in rows],
                    [(r | {"run_id": "other"}) if r["decoder"] == "wmedia" else r for r in rows],
                    [(r | {"version": "wrong"}) if r["decoder"] == "libvpx" else r for r in rows],
                    [r | {"rounds": "4"} for r in rows], [r | {"ffmpeg": "unused"} for r in rows]):
            self.assertRaises(ValueError, dual.finish, self.args, TABLE, bad, "libvpx")
            self.assertFalse(self.args.results.exists())

    def test_local_csv_is_exclusive_and_reports_work_without_executables(self):
        self.args.csv = self.args.results
        self.assertTrue(dual.finish(self.args, TABLE, self.rows((89, 100, 80)), "libvpx"))
        self.assertRaises(FileExistsError, dual.finish, self.args, TABLE, self.rows(), "libvpx")
        self.assertTrue(self.report())
        self.args.require_target = True
        self.assertFalse(self.report())
        self.assertRaisesRegex(ValueError, "missing inputs", self.report, ["a", "b"])
        self.args.threads = [1, 8]
        self.assertRaisesRegex(ValueError, "thread counts", self.report)

    def test_whole_points_cannot_switch_control_builds_during_one_run(self):
        first = self.rows()
        second = self.rows(stream="b")
        self.assertEqual(len(dual.points(TABLE, first + second, "libvpx")), 2)
        for mismatched in (self.rows(stream="b", build="different"),
                           [row | {"ffmpeg_sha256": "e" * 64} for row in second],
                           [row | {"protocol": row["protocol"].split("/build=")[0]} for row in second]):
            self.assertRaises(ValueError, dual.points, TABLE, first + mismatched, "libvpx")

    def test_each_ratio_has_its_own_regression_check_and_pinned_context(self):
        self.args.save = True
        for idx, speeds, build in (("1", (100, 100, 60), "A"), ("2", (90, 100, 90), "B"),
                                   ("3", (100, 100, 75), "A")):
            dual.finish(self.args, TABLE, self.rows(speeds, idx, build=build), "libvpx")
            self.assertEqual(self.report(), idx != "3")
        self.assertIn("vs ffmpeg fell", self.out.getvalue())
        self.assertNotIn("vs libvpx fell", self.out.getvalue())


if __name__ == "__main__":
    unittest.main()
