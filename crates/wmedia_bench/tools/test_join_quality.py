"""Assemble nominal checks, failures and shared controls using synthetic inputs."""
from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import join_quality as join
import tracks


class JoinTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.folder = Path(temp.name)
        self.manifest = {"demo": {"height": "720", "split": "dev"}}
        self.log = self.folder / "live-dev.log"
        self.log.write_text("")
        self.csv = self.folder / "live-dev.csv"
        self.data = {}
        for side in ("reference", "wmedia"):
            for p in tracks.ladder("live", 720):
                k = ("live", "demo", str(p), side)
                self.data[k] = dict(zip(join.KEY, k), pair="0", sha256=str(p)[0] * 64)
        self.missing = ("live", "demo", "1000000", "wmedia")

    def collect(self, controls=None):
        join.write(self.csv, tracks.HEADER, self.data)
        return join.collect(self.folder, self.manifest, ["live"], controls)

    def test_failure_must_explain_missing_point(self):
        self.data.pop(self.missing)
        with self.assertRaisesRegex(ValueError, "missing"):
            self.collect()
        self.log.write_text('Error: "Failed(Frame { pts: Some(Timestamp { ticks: 27, BufferExceeded })"\n'
                            'FAILED_POINT live demo 1000000 wmedia 0 Command\n')
        data, failed = self.collect()
        self.assertEqual(len(data), 7)
        self.assertEqual(failed[self.missing]["reason"], "BufferExceeded")
        self.assertEqual(failed[self.missing]["rejected_input_pts"], "27")

    def test_controls_cannot_be_mixed(self):
        controls = self.folder / "primary.csv"
        join.write(controls, tracks.HEADER, self.data)
        with self.assertRaisesRegex(ValueError, "wrong quality"):
            self.collect(controls)
        self.data = {k: r for k, r in self.data.items() if k[-1] == "wmedia"}
        self.assertEqual(len(self.collect(controls)[0]), 8)

    def test_extension_must_add_both_sides(self):
        extra = self.folder / "extension.csv"
        join.write(extra, tracks.HEADER, {self.missing: self.data.pop(self.missing)})
        with self.assertRaisesRegex(ValueError, "extension"):
            self.collect()
        self.data[self.missing] = dict(zip(join.KEY, self.missing), pair="0", sha256="a"*64)
        rows = {}
        for side in ("reference", "wmedia"):
            k = ("live", "demo", "500000", side)
            rows[k] = dict(zip(join.KEY, k), pair="0", sha256="a"*64)
            join.write(extra, tracks.HEADER, rows)
            if len(rows) == 1:
                with self.assertRaisesRegex(ValueError, "missing"):
                    self.collect()
        self.assertEqual(len(self.collect()[0]), 10)
        split = extra.rename(self.folder / "extension-dev.csv")
        self.assertEqual(len(self.collect()[0]), 10)
        split.rename(self.folder / "extension-regression.csv")
        with self.assertRaisesRegex(ValueError, "extension"):
            self.collect()

    def test_quality_rejects_timed_data(self):
        self.data[self.missing]["wall_fps"] = 125
        with self.assertRaisesRegex(ValueError, "decoded"):
            self.collect()

    def test_gop_must_match_the_manifest_even_on_short_windows(self):
        self.manifest["demo"]["fps"] = "30000/1001"
        for row in self.data.values():
            row["execution"] = ("wmedia/8/8/10" if row["side"] == "wmedia" else
                                "x264/auto/12/4/10/" + "a" * 64) + "/gop59"
        args = [str(self.folder), "--mode", "live"]
        with (redirect_stdout(StringIO()),
              patch.object(join.scorecard, "inputs", return_value=self.manifest),
              patch.object(join.subprocess, "run") as bd):
            for tag in ("wmedia/8/8/10", "wmedia/8/8/10/gop60"):
                self.data[self.missing]["execution"] = tag
                join.write(self.csv, tracks.AUDITED_HEADER, self.data)
                with self.assertRaisesRegex(ValueError, "GOP"):
                    join.main(args)
            bd.assert_not_called()
            self.data[self.missing]["execution"] = "wmedia/8/8/10/gop59"
            join.write(self.csv, tracks.AUDITED_HEADER, self.data)
            join.main(args)
            bd.assert_called_once()

    def test_motion_manifest_sets_its_own_denominator(self):
        manifest = tracks.DEFAULT.with_name("motion-dev.csv")
        clips = join.scorecard.inputs(("dev",), manifest)
        args = [str(self.folder), "--manifest", str(manifest), "--mode", "live"]
        with redirect_stdout(StringIO()), patch.object(join.subprocess, "run") as bd:
            join.write(self.csv, tracks.HEADER, self.data)
            with self.assertRaisesRegex(ValueError, "wrong quality"):
                join.main(args)
            data = {}
            for clip, meta in clips.items():
                for p in tracks.ladder("live", int(meta["height"])):
                    for side in ("reference", "wmedia"):
                        k = ("live", clip, str(p), side)
                        data[k] = dict(zip(join.KEY, k), pair="0", sha256="a" * 64)
            join.write(self.csv, tracks.HEADER, data)
            join.main(args)
            bd.assert_called_once()
            rows = list(join.report.rows(self.folder / "quality.csv"))
            self.assertEqual({tuple(r[k] for k in join.KEY) for r in rows}, set(data))
        for option, message in (("--pin-history", "original manifest"),
                                ("--validation", "no clips")):
            with self.subTest(option=option), redirect_stderr(StringIO()) as err:
                with self.assertRaises(SystemExit):
                    join.main([*args, option])
                self.assertIn(message, err.getvalue())

    def test_history_pins_x264_and_rejects_wmedia_changes(self):
        rec = ("recording", "demo", "27", "reference")
        self.data[rec] = dict(zip(join.KEY, rec), pair="0", sha256="a"*64)
        for name in ("r25/live.csv", "development/quality.csv", "r14/tier.csv", "r20/recording.csv"):
            path = self.folder / name
            path.parent.mkdir()
            rows = {k: v for k, v in self.data.items() if k != rec} if name.startswith("r25") else {}
            join.write(path, tracks.HEADER, {rec: self.data[rec]} if name.startswith("r20") else rows)
        control = (*self.missing[:3], "reference")
        self.data[control]["sha256"] = "e"*64
        self.data[rec]["sha256"] = "b"*64
        fresh = join.pin_history(self.data, self.folder)
        self.assertEqual(fresh[rec]["sha256"], "b"*64)
        self.assertEqual(self.data[rec]["sha256"], "a"*64)
        self.assertEqual(fresh[control]["sha256"], "e"*64)
        self.assertEqual(self.data[control]["sha256"], "1"*64)
        self.data[self.missing]["sha256"] = "d"*64
        with self.assertRaisesRegex(ValueError, "deterministic"):
            join.pin_history(self.data, self.folder)
