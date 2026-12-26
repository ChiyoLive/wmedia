"""Timing order, stream checks and ratios when comparing two encoder builds."""
from contextlib import redirect_stderr, redirect_stdout
import csv
from fractions import Fraction
from io import StringIO
import os
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import compare_builds as compare

FIXTURE = {f"{s}{h}" for s in ("camera", "game", "screen") for h in (720, 1080)}
SPEED = {"openh264": 100.0, "x264": 200.0, "old": 100.0, "new": 110.0}


class CompareBuildsTests(unittest.TestCase):
    def run_main(self, *options, stream=lambda build, call: build, clips=FIXTURE):
        """Replace the encoders. `stream` maps a build and call number to a stream hash."""
        if "--input" not in options and "--split" not in options:
            options += tuple(item for c in sorted(clips) for item in ("--input", c))
        self.calls = []
        self.envs = []

        def measure(args, src, height, point, ours, pair, **kwargs):
            reference = "openh264" if compare.tracks.uses_openh264(args, args.mode) else "x264"
            build = args.encoder.name if ours else reference
            self.calls.append((args.mode, build))
            self.envs.append(args.encoder_env)
            if reference == "openh264":
                self.assertEqual(args.tools, "modes-angles")
            row = dict.fromkeys(compare.tracks.AUDITED_HEADER, 1)
            row.update(mode=args.mode, clip=src.stem, point=point, pair=pair,
                       wall_fps=SPEED[build], sha256=stream(build, len(self.calls)))
            return list(row.values())

        with TemporaryDirectory() as tmp, patch.dict(os.environ, {"WMEDIA_CORPUS_DIR": tmp}, clear=True):
            builds = [Path(tmp) / name for name in ("old", "new")]
            for path in builds:
                path.touch()
            sources = [(Path(name + ".yuv"), 1280, 720, Fraction(60), 120) for name in sorted(clips)]
            with (patch("sys.argv", ["compare", *map(str, builds), *options]),
                  patch.object(compare.tracks, "locked_inputs", return_value=sources) as inputs,
                  patch.object(compare.tracks, "check_control_version"),
                  patch.object(compare.tracks, "measure", side_effect=measure),
                  redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()) as err):
                try:
                    compare.main()
                finally:
                    self.inputs, self.out, self.err = inputs, out.getvalue(), err.getvalue()
        return list(csv.DictReader(StringIO(self.out)))

    def test_alternates_x264_and_both_builds_with_the_frozen_preset(self):
        rows = self.run_main("--mode", "live", "--workers", "6")
        order = ["x264", "old", "new", "new", "old", "x264", "x264", "old", "new"]
        self.assertEqual([b for _, b in self.calls], order * 6)
        self.assertEqual([r["build"] for r in rows[:3]], ["x264", "control", "candidate"])
        self.assertEqual(self.inputs.call_args.args[2], FIXTURE)
        with patch.dict(os.environ, {}, clear=True):
            _, preset = compare.tracks.preset("mac-dev4", "live")
        for env in self.envs:
            self.assertLessEqual(preset.items(), env.items())
            self.assertEqual((env["WMEDIA_BENCH_WORKERS"], env["WMEDIA_BENCH_SLICES"]), ("6", "6"))

    def test_no_reference_times_only_the_builds(self):
        self.run_main("--no-reference", "--rounds", "2")
        self.assertEqual({m for m, _ in self.calls}, set(compare.tracks.MODES))
        self.assertNotIn("x264", {b for _, b in self.calls})

    def test_zero_latency_alternates_with_x264_like_the_other_modes(self):
        self.run_main("--mode", "zero", "--input", "camera720", clips={"camera720"})
        self.assertEqual([b for _, b in self.calls[:6]], ["x264", "old", "new", "new", "old", "x264"])
        self.assertIn("candidate/x264=0.550", self.err)

    def test_zero_baseline_uses_openh264_and_its_own_preset(self):
        self.run_main("--mode", "zero", "--profile", "baseline", "--openh264", "oh")
        self.assertEqual([b for _, b in self.calls[:3]], ["openh264", "old", "new"])
        self.assertIn("candidate/openh264=1.100", self.err)
        with self.assertRaises(SystemExit):
            self.run_main("--mode", "zero", "--profile", "baseline")

    def test_reports_ratios_of_medians(self):
        self.run_main("--mode", "recording", "--input", "camera720", clips={"camera720"})
        last = self.err.splitlines()[-1]
        self.assertEqual(last, "recording geomean of 1 candidate/control=1.100 "
                               "control/x264=0.500 candidate/x264=0.550")

    def test_changed_streams_fail_only_when_identity_is_required(self):
        self.run_main("--mode", "live")
        self.assertIn("streams=differ", self.err)
        with self.assertRaisesRegex(ValueError, "streams differ"):
            self.run_main("--mode", "live", "--identical")
        # x264 may vary between runs and never takes part in the check.
        self.run_main("--mode", "live", "--identical",
                      stream=lambda build, call: call if build == "x264" else "same")
        self.assertNotIn("streams=differ", self.err)

    def test_rejects_a_build_whose_stream_changes_between_rounds(self):
        with self.assertRaisesRegex(ValueError, "unstable stream from control"):
            self.run_main("--mode", "live", stream=lambda build, call: call if build == "old" else build)

    def test_rejects_missing_clips_and_the_same_build_twice(self):
        with self.assertRaises(SystemExit):
            self.run_main("--input", "camera720", "--input", "absent", clips={"camera720"})
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "build"
            path.touch()
            with (patch("sys.argv", ["compare", str(path), str(path)]),
                  redirect_stderr(StringIO()), self.assertRaises(SystemExit)):
                compare.main()


if __name__ == "__main__":
    unittest.main()
