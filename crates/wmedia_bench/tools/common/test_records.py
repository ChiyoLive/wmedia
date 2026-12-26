from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import records
from record_fixtures import archive, version

TABLE = records.Records("encoder", ("encoder", "backend", "version", "clip"), ("clip", "backend"),
                        {"fps": "1/s", "cpu": "ms/frame"}, free=("backend",))


def rows(encoder, backend, **values):
    with patch.object(records.process, "machine", return_value="cpu"):
        return TABLE.rows(SimpleNamespace(rounds=3), version(), values, protocol="test",
                          encoder=encoder, backend=backend, clip="a")


class RecordsTests(unittest.TestCase):
    def test_rows_survive_the_file(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "new/results.csv"
            for _ in range(2):
                TABLE.append(path, rows("wmedia", "x", fps=100.04, cpu=2))
            self.assertEqual([r["value"] for r in TABLE.read(path)], ["100.04", "2"] * 2)
            self.assertEqual({r["commit"] + r["version"] for r in TABLE.read(path)}, {"abcabc"})
            path.write_text(path.read_text().replace("\n2,", "\n0,"))
            with self.assertRaisesRegex(ValueError, "another schema"):
                TABLE.append(path, [])
            path.write_text("a,b\n")
            self.assertRaises(ValueError, TABLE.read, path)

    def test_bad_metrics_cannot_hide_a_regression(self):
        with TemporaryDirectory() as tmp:
            for field, value in (("unit", "s"), ("value", "nan"), ("value", "inf"), ("value", "0")):
                with self.subTest(field=field, value=value):
                    path = Path(tmp) / f"{value}.csv"
                    row, = rows("wmedia", "x", fps=91)
                    archive(TABLE, path, [{k: v for k, v in row.items() if k in TABLE.archive}
                                          | {"schema": "1", field: value}])
                    with self.assertRaisesRegex(ValueError, "metric or unit|invalid fps"):
                        TABLE.read(path)

    def test_old_results_are_read_only(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "results.csv"
            old = {k: v for k, v in rows("wmedia", "x", fps=100)[0].items() if k in TABLE.archive}
            archive(TABLE, path, [old | {"schema": "1"}])
            saved = path.read_bytes()
            self.assertEqual(TABLE.read(path)[0]["schema"], "1")
            with self.assertRaisesRegex(ValueError, "read-only"):
                TABLE.append(path, rows("wmedia", "x", fps=102))
            self.assertEqual(path.read_bytes(), saved)
            self.assertNotEqual(records.history(path, "speed"), path)

    def test_only_comparable_runs_can_regress(self):
        with TemporaryDirectory() as tmp, redirect_stdout(StringIO()):
            path = Path(tmp) / "history.csv"
            def sample(fps, **change):
                TABLE.append(path, [row | change for side in ("wmedia", "ffmpeg")
                                    for row in rows(side, "x", fps=fps if side == "wmedia" else 100)])

            def ok():
                return TABLE.report(path, "cpu", lambda _: True, lambda _: "", "{clip}".format_map)
            sample(100)
            for field in ("protocol", "rounds", "platform", "build", "ffmpeg", "ffmpeg_sha256"):
                sample(50, run_id=field, **{field: "different"})
                self.assertTrue(ok())
            sample(80, run_id="rerun", binary_sha256="c" * 64)
            self.assertFalse(ok(), "two runs on one day and commit must remain separate")

    def test_independent_histories_are_sorted_without_mixing_or_duplicate_runs(self):
        with TemporaryDirectory() as tmp, redirect_stdout(StringIO()):
            first, second = Path(tmp) / "first.csv", Path(tmp) / "second.csv"
            for path, run, fps in [(first, "01", 100), (second, "02", 90)]:
                TABLE.append(path, [r | {"run_id": run} for side in ("wmedia", "ffmpeg")
                                    for r in rows(side, "x", fps=fps if side == "wmedia" else 100)])
            self.assertFalse(TABLE.report((second, first), "cpu", lambda _: True, lambda _: "", "{clip}".format_map))
            with self.assertRaisesRegex(ValueError, "overlapping"):
                TABLE.read((first, second, first))

    def test_only_a_run_with_the_requested_backend_can_be_latest(self):
        with TemporaryDirectory() as tmp, redirect_stdout(StringIO()):
            path = Path(tmp) / "history.csv"
            for backend in ("one", "two"):
                TABLE.append(path, [r | {"run_id": backend} for side in ("wmedia", "ffmpeg")
                                    for r in rows(side, backend if side == "wmedia" else "common", fps=100)])
            def show(selected):
                self.assertEqual({r["run_id"] for r in selected}, {"one"})
                return ""
            self.assertTrue(TABLE.report(path, "cpu", lambda r: r["backend"] != "two", show, "{clip}".format_map))

    def test_one_reference_can_serve_several_points(self):
        found = TABLE.points(rows("wmedia", "x", fps=90) + rows("ffmpeg", "y", fps=100) + rows("wmedia", "y", fps=99))
        self.assertEqual({TABLE.names(k)["backend"]: (a["fps"], b["fps"]) for k, (a, b) in found.items()},
                         {"x": (90, 100), "y": (99, 100)})

    def test_sides_alternate(self):
        calls = []
        runs = records.alternate({name: lambda name=name: calls.append(name) or len(calls) for name in "abc"}, 3)
        self.assertEqual("".join(calls), "abccbaabc")
        self.assertEqual(runs, {"a": [1, 6, 7], "b": [2, 5, 8], "c": [3, 4, 9]})

    def test_the_difference_leaves_out_the_start(self):
        # Two seconds to start and half a second per picture.
        short, long = ({"fps": n / (2 + n / 2), "cpu": (1000 + n * 10) / n, "memory": n, "first": n} for n in (4, 20))
        result = records.difference(short, long, [4, 20], ("first",))
        self.assertEqual({k: round(v, 9) for k, v in result.items()}, {"fps": 2, "cpu": 10, "memory": 20, "first": 4})
        with self.assertRaisesRegex(ValueError, "less time"):
            records.difference(short | {"fps": .1}, long | {"fps": 100}, [4, 20])
        # Sound has seconds instead of pictures and another name for its speed.
        sound = [{"realtime": v["fps"], "cpu": v["cpu"]} for v in (short, long)]
        self.assertAlmostEqual(records.difference(*sound, [4, 20], speed="realtime")["realtime"], 2)

    def test_report_takes_other_rules(self):
        sound = records.Records("encoder", ("encoder", "clip"), ("clip",), {"realtime": "s/s"}, speed="realtime")
        before, after = ({("cpu", "a"): ("c1", ({"realtime": v}, {"realtime": 100}))} for v in (90, 80))
        before, after = ({("cpu", *("" for _ in records.MATCH), "a"): next(iter(points.values()))}
                         for points in (before, after))
        after = {key: sides for key, (_, sides) in after.items()}
        self.assertEqual(list(sound.slower(before, after, "{clip}".format_map)), ["a fell from 90% at c1 to 80%"])
        with TemporaryDirectory() as tmp, redirect_stdout(StringIO()) as out:
            path = Path(tmp) / "results.csv"
            for commit in "ab":
                TABLE.append(path, [r | {"commit": commit, "date": commit} for side in ("wmedia", "ffmpeg")
                                    for r in rows(side, "x", fps=9, cpu=2)])
            for found, ok in (([], True), (["clip a is worse"], False)):
                self.assertEqual(TABLE.report(path, "cpu", lambda _: True, lambda _: "", "{clip}".format_map,
                                              lambda *_, found=found: found, "worse than ever"), ok)
        self.assertIn("1 are worse than ever.\nclip a is worse", out.getvalue())


if __name__ == "__main__":
    unittest.main()
