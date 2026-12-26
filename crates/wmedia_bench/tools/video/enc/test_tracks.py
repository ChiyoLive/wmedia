"""Timing and geometry checks for tracks.py, without requiring external encoders."""
from contextlib import redirect_stderr, redirect_stdout
import csv
import sys
from io import StringIO
from tempfile import TemporaryDirectory
from fractions import Fraction
import os
from pathlib import Path
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import tracks


class TrackTests(unittest.TestCase):
    def test_x264_release_is_pinned_before_encoding(self):
        args = SimpleNamespace(execution="machine", x264_version=None)
        version = SimpleNamespace(returncode=0, stdout="x264 0.164.3108 31e19f9\nbuilt yesterday\n")
        with (patch.object(tracks.shutil, "which", return_value="/tmp/x264") as lookup,
              patch.object(tracks.subprocess, "run", return_value=version) as run,
              patch.object(tracks.corpus, "digest", return_value="a" * 64), redirect_stderr(StringIO()) as log):
            with self.assertRaisesRegex(ValueError, "expected x264 0.165.3222"):
                tracks.check_control_version(args, ["zero", "live"])
            run.assert_called_once_with(["/tmp/x264", "--version"], text=True, capture_output=True)
            args.x264_version = "0.164.3108 31e19f9"
            tracks.check_control_version(args, ["recording"])
            self.assertIn("sha256=" + "a" * 64, log.getvalue())
            args.x264_version = None
            version.stdout = f"x264 {tracks.X264_VERSION}\n"
            tracks.check_control_version(args, ["live"])
            version.returncode = 1
            with self.assertRaises(ValueError):
                tracks.check_control_version(args, ["live"])
            lookup.return_value = None
            with self.assertRaisesRegex(ValueError, "PATH"):
                tracks.check_control_version(args, ["recording"])

    def test_unrelated_modes_and_archives_do_not_require_a_new_x264(self):
        args = SimpleNamespace(execution="machine", x264_version=None)
        args.openh264 = Path("ohbench")
        with patch.object(tracks.shutil, "which") as lookup:
            tracks.check_control_version(args, ["zero"])
            args.side = "candidate"
            tracks.check_control_version(args, ["live"])
            args.side, args.execution = "both", "fixed4"
            tracks.check_control_version(args, ["recording"])
            lookup.assert_not_called()

    def test_reconstruction_checks_every_chunk_and_both_ends_of_file(self):
        with TemporaryDirectory() as tmp:
            a, b = Path(tmp) / "decoded.yuv", Path(tmp) / "recon.yuv"
            size = 1 << 20
            data = bytes(range(256)) * (size // 256) + b"xyz"
            a.write_bytes(data)
            b.write_bytes(data)
            tracks.check_reconstruction(a, b)
            for offset in (0, size - 1, size, size + 2):
                with self.subTest(offset=offset):
                    b.write_bytes(data[:offset] + bytes([data[offset] ^ 1]) + data[offset + 1:])
                    with self.assertRaisesRegex(ValueError, f"at byte {offset}$"):
                        tracks.check_reconstruction(a, b)
            b.write_bytes(data[:size])
            for left, right in ((a, b), (b, a)):
                with self.assertRaisesRegex(ValueError, f"at byte {size}$"):
                    tracks.check_reconstruction(left, right)

    def setUp(self):
        self.args = SimpleNamespace(mode="live", tools="aq", encoder=Path("bench"),
                                    test="screen", flat_b=False, no_bframes=False)

    def test_auto_preserves_the_rest_of_the_control(self):
        def command():
            return tracks.command(self.args, Path("sample.yuv"), 1080, 8_000_000, False,
                                  width=1920, fps=60, frames=120)
        fixed = command()
        pos = fixed.index("--threads")
        self.assertEqual(fixed[pos + 1], 4)
        self.args.x264_threads = "auto"
        self.assertEqual(command(), fixed[:pos] + fixed[pos + 2:])
        self.args.x264_threads = "8"
        self.assertEqual(command()[pos + 1], 8)

    def test_keyint_and_archive_commands(self):
        for fps, short, long in [(25, 50, 100), (30, 60, 120), (60, 120, 240),
                                 (Fraction(30000, 1001), 59, 119), (Fraction(60000, 1001), 119, 239)]:
            for mode in tracks.MODES:
                limit = long if mode == "recording" else short
                self.assertEqual(tracks.keyint(mode, fps), limit)
                self.args.mode = mode
                for execution in ("fixed4", "machine"):
                    self.args.execution = execution
                    args = self.args, "input", 720, 2_000_000
                    opts = dict(width=1280, fps=fps, frames=900)
                    candidate = tracks.command(*args, True, **opts)
                    self.assertEqual("--legacy-gop" in candidate, execution == "fixed4")
                    if mode != "zero":
                        cmd = tracks.command(*args, False, **opts)
                        self.assertEqual(cmd[cmd.index("--keyint") + 1], limit if execution == "machine" else 60)
        for fps in (Fraction(1, 3), 1 << 31):
            with self.assertRaises(ValueError):
                tracks.keyint("live", fps)

    def test_idrs_count_pictures_and_check_the_tail(self):
        # Two slices per picture, mixed three and four byte start codes.
        i = b"\0\0\0\1\x65\x80\0\0\1\x65\x40"
        p = b"\0\0\1\x41\xc0\0\0\1\x41\x20"
        stream = i + p * 2 + i + p
        self.assertEqual(tracks.check_idrs(stream, 5, 3, periodic=True), [0, 3])
        self.assertEqual(tracks.check_idrs(i + stream, 6, 3, periodic=False), [0, 1, 4])
        for bad, n in [(stream, 6), (p + stream, 6), (i + p * 3, 4), (i + p * 3 + i, 5)]:
            with self.assertRaisesRegex(ValueError, "IDR"):
                tracks.check_idrs(bad, n, 3, periodic=False)
        with self.assertRaisesRegex(ValueError, "IDR"):
            tracks.check_idrs(i + stream, 6, 3, periodic=True)

    def test_default_uses_machine_and_archive_is_reproducible(self):
        def config(execution="machine", **args):
            parser = tracks.argparse.ArgumentParser()
            tracks.add_execution_options(parser)
            cfg = parser.parse_args(["--execution", execution])
            vars(cfg).update(args)
            tracks.resolve_execution(cfg, ["recording"])
            return cfg

        original = {"PATH": "sample"}
        with patch.object(tracks, "available_cpus", return_value=8):
            args = config()
            self.assertEqual((args.x264_threads, args.workers, args.slices), ("auto", 8, 8))
            self.assertEqual(tracks.execution_env(args, original),
                             dict(original, WMEDIA_BENCH_WORKERS="8", WMEDIA_BENCH_SLICES="8"))
            self.assertEqual(original, {"PATH": "sample"})
            self.assertEqual(config(workers=32).slices, 16)
            self.assertEqual(config(workers=8, slices=6).slices, 6)
            archive = config("fixed4")
            self.assertEqual((archive.x264_threads, archive.workers, archive.slices), ("4", 4, 4))
            self.assertIs(tracks.execution_env(archive, original), original)
            with self.assertRaises(ValueError):
                config("fixed4", workers=8)
            for flag, value in [("workers", 0), ("workers", 256), ("slices", 17), ("slices", -1)]:
                with self.assertRaises(ValueError):
                    config(**{flag: value})

    def test_profile_is_read_back_from_the_candidate_sps(self):
        line = "track workers=8 slices=8 lookahead=0 keyint=120"
        cfg = SimpleNamespace(mode="zero", workers=8, slices=8)
        for name, sps in (("high", b"\x64\x0c"), ("baseline", b"\x42\xc0")):
            cfg.profile = name
            stream = b"\0\0\0\1\x67" + sps + b"\x28"
            tag = tracks.execution_tag(cfg, True, stream, line, 60)
            self.assertEqual(tag, f"wmedia/8/8/0/{name}/gop120")
            cfg.profile = "baseline" if name == "high" else "high"
            with self.assertRaisesRegex(ValueError, "expected ZeroLatency"):
                tracks.execution_tag(cfg, True, stream, line, 60)
        for bad in (b"", b"\0\0\1\x67\x64\0\x28"):
            with self.assertRaisesRegex(ValueError, "SPS"):
                tracks.zero_profile(bad)

    def test_zero_profiles_are_paired_before_encoding(self):
        for mode, profile, wrapper in (("zero", "high", "oh"), ("live", "baseline", None),
                                       ("recording", "baseline", "oh"), ("zero", "baseline", None)):
            with self.assertRaises(ValueError):
                tracks.resolve_profile(SimpleNamespace(profile=profile, openh264=wrapper), [mode])
        cfg = SimpleNamespace(profile="baseline", side="candidate")
        tracks.resolve_profile(cfg, ["zero"])
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(tracks.preset("mac-dev4", "zero", profile="baseline")[0], "modes-angles")
            self.assertEqual(tracks.preset("mac-dev4", "zero", profile="high")[0], "modes-rdo-angles")

    def test_openh264_keeps_the_fixed_slice_count_with_auto_workers(self):
        self.args.mode = "zero"
        self.args.openh264 = Path("ohbench")
        self.args.execution = "machine"
        cmd = tracks.command(self.args, "src", 720, 2_000_000, False, width=1280, fps=60, frames=120)
        self.assertEqual(cmd[5:], [1280, 60, 1, "auto"])
        log = "v2.7.0 threads=4 slices=4 keyint=120 fps=60"
        self.assertEqual(tracks.execution_tag(self.args, False, b"", log, 60), "openh264/auto/4/4/0/gop120")
        for bad in (log.replace("slices=4", "slices=8"), log.replace("120", "60")):
            with self.assertRaises(ValueError):
                tracks.execution_tag(self.args, False, b"", bad, 60)
        self.args.x264_threads = "auto"
        with self.assertRaisesRegex(ValueError, "OpenH264"):
            tracks.resolve_execution(self.args, ["zero"])

    def test_x264_zero_reference_has_its_own_command_and_policy(self):
        self.args.mode, self.args.execution = "zero", "machine"
        tracks.add_execution_options(parser := tracks.argparse.ArgumentParser())
        cfg = parser.parse_args(["--x264-threads", "4"])
        tracks.resolve_execution(cfg, ["zero"])
        self.assertEqual(cfg.x264_threads, "4")
        self.args.x264_threads = "auto"
        cmd = tracks.command(self.args, "src", 720, 2_000_000, False, width=1280, fps=60, frames=120)
        self.assertEqual(cmd[0], "x264")
        for flag, value in [("--preset", "veryfast"), ("--tune", "zerolatency"), ("--profile", "high"),
                            ("--bitrate", 2000), ("--vbv-bufsize", 2000), ("--keyint", 120)]:
            self.assertEqual(cmd[cmd.index(flag) + 1], value)
        self.args.mode = "live"
        self.assertNotIn("--tune", tracks.command(self.args, "src", 720, 2_000_000, False,
                                                  width=1280, fps=60, frames=120))
        sei = (b"\0x264 - core 165 - options: threads=8 lookahead_threads=8 rc_lookahead=0 "
               b"mbtree=0 sliced_threads=1 bframes=0 keyint=120\0")
        self.assertTrue(tracks.x264_tag(sei, "zero", "auto", 60).startswith("x264/auto/8/8/0/"))
        single = sei.replace(b"sliced_threads=1", b"sliced_threads=0")
        tracks.x264_tag(single.replace(b" threads=8", b" threads=1"), "zero", "auto", 60)
        for bad in (single, sei.replace(b"rc_lookahead=0", b"rc_lookahead=10"),
                    sei.replace(b"bframes=0", b"bframes=3"), sei.replace(b"mbtree=0", b"mbtree=1")):
            with self.assertRaisesRegex(ValueError, "threading policy"):
                tracks.x264_tag(bad, "zero", "auto", 60)

    def test_zero_defaults_to_pinned_x264_and_rejects_the_wrong_ladder(self):
        args = SimpleNamespace(execution="machine", x264_version=None, x264_threads="auto")
        with (patch.object(tracks.shutil, "which", return_value=None),
              self.assertRaisesRegex(ValueError, "PATH")):
            tracks.check_control_version(args, ["zero"])
        x264 = dict(mode="zero", clip="demo", side="reference",
                    execution="x264/auto/8/8/0/" + "a"*64 + "/gop120")
        cisco = dict(x264, execution="openh264/auto/4/4/0/gop120")
        for path, correct, wrong in [(None, x264, cisco), (Path("ohbench"), cisco, x264)]:
            args.openh264 = path
            tracks.check_execution(args, [correct], {"demo": 60})
            with self.assertRaisesRegex(ValueError, "execution settings"):
                tracks.check_execution(args, [wrong], {"demo": 60})

    def test_zero_archive_cannot_silently_change_control(self):
        args = SimpleNamespace(execution="fixed4", workers=None, slices=None, x264_threads=None)
        with self.assertRaisesRegex(ValueError, "archive replay"):
            tracks.resolve_execution(args, ["zero"])
        args.openh264 = Path("ohbench")
        tracks.resolve_execution(args, ["zero"])

    def test_apple_silicon_control_requires_native_simd_and_high_profile(self):
        log = "using cpu capabilities: ARMv8 NEON DotProd\nprofile High, level 4.2, 4:2:0, 8-bit"
        with (patch.object(tracks.sys, "platform", "darwin"),
              patch.object(tracks.os, "uname", return_value=SimpleNamespace(machine="arm64"), create=True)):
            tracks.check_x264_log(log)
            for bad in (log.replace("NEON", "SSE2"), log.replace("High", "Main"),
                        log.replace("ARMv8 NEON DotProd", "none!"), ""):
                with self.assertRaises(ValueError):
                    tracks.check_x264_log(bad)

    def test_execution_readback_includes_lookahead_and_distinguishes_controls(self):
        self.args.workers, self.args.slices, self.args.x264_threads = 8, 8, "auto"
        line = "track workers=8 slices=8 lookahead=10 keyint=120"
        self.assertEqual(tracks.execution_tag(self.args, True, b"", line, 60), "wmedia/8/8/10/gop120")
        for bad in (line.replace("workers=8", "workers=4"), line.replace("lookahead=10", "lookahead=11"),
                    line.replace("120", "60")):
            with self.assertRaises(ValueError):
                tracks.execution_tag(self.args, True, b"", bad, 60)
        sei = (b"\0x264 - core 164 - options: threads=12 lookahead_threads=4 rc_lookahead=10 "
               b"mbtree=1 sliced_threads=0 bframes=3 keyint=120\0")
        tag = tracks.x264_tag(sei, "live", "auto", 60)
        self.assertTrue(tag.startswith("x264/auto/12/4/10/"))
        for mode, count, stream in [("live", "4", sei), ("recording", "auto", sei),
                                    ("live", "auto", sei.replace(b"keyint=120", b"keyint=60")),
                                    ("live", "auto", b""), ("live", "auto", sei.replace(b"mbtree=1", b"mbtree=0"))]:
            with self.assertRaises(ValueError):
                tracks.x264_tag(stream, mode, count, 60)
        self.args.execution = "machine"
        control = dict(mode="live", clip="demo", side="reference", execution=tag)
        rates = {"demo": 60}
        tracks.check_execution(self.args, [control], rates)
        with self.assertRaisesRegex(ValueError, "GOP"):
            tracks.check_execution(self.args, [control], {"demo": 30})
        for stale in (dict(control, execution=""), dict(control, execution=tag.replace("auto", "4")),
                      dict(control, execution=tag.removesuffix("/gop120")),
                      dict(control, side="wmedia", execution="wmedia/4/4/10/gop120")):
            with self.assertRaises(ValueError):
                tracks.check_execution(self.args, [stale], rates)
        self.args.execution = "fixed4"
        with self.assertRaises(ValueError):
            tracks.check_execution(self.args, [control], rates)

    def test_locked_inputs_only_verify_the_requested_split(self):
        rows = {
            "excluded": dict(split="test", media="video"),
            "sound": dict(split="dev", media="audio", clip_id="sound"),
            "chosen": dict(split="dev", media="both", width="1920", height="1080", fps="30000/1001",
                           frame_count="600", clip_id="chosen", pixel_sha256="abcd"),
        }
        with (patch.object(tracks.selection, "load", return_value=rows),
              patch.object(tracks.corpus, "check_pair") as check,
              patch.object(Path, "is_file", return_value=True),
              patch.object(tracks.corpus, "pixels") as pixels):
            path = Path("cache/clips/abcd/chosen.yuv")
            self.assertEqual(list(tracks.locked_inputs("dev", Path("cache"))),
                             [(path, 1920, 1080, Fraction(30000, 1001), 600)])
            check.assert_called_once_with(rows, rows)
            pixels.assert_called_once_with(rows["chosen"], path)
            pixels.side_effect = ValueError("pixel hash")
            with self.assertRaisesRegex(ValueError, "pixel hash"):
                list(tracks.locked_inputs("dev", Path("cache")))

    def test_alternate_recipe_uses_its_own_lock_and_denominator(self):
        import scorecard
        manifest = Path("audit/extra.csv")
        rows = {
            "outside": dict(split="test", media="video"),
            "sound": dict(split="dev", media="audio", clip_id="sound"),
            "chosen": dict(split="dev", media="video", width="1280", height="720", fps="50",
                           frame_count="120", clip_id="chosen", pixel_sha256="abcd"),
        }
        with (patch.object(tracks.selection, "load", return_value=rows) as load,
              patch.object(tracks.corpus, "check_pair"),
              patch.object(Path, "is_file", return_value=True),
              patch.object(tracks.corpus, "pixels") as pixels):
            files = list(tracks.locked_inputs("dev", Path("audit"), manifest=manifest))
            self.assertEqual(files, [(Path("audit/clips/abcd/chosen.yuv"), 1280, 720, 50, 120)])
            self.assertEqual(scorecard.inputs(["dev"], manifest), {"chosen": rows["chosen"]})
            self.assertEqual([c.args[0] for c in load.call_args_list],
                             [Path("audit/extra.lock.csv"), manifest] * 2)
            pixels.assert_called_once_with(rows["chosen"], files[0][0])
        with (patch("sys.argv", ["tracks", "live", "quality", "input.yuv", "--manifest", str(manifest)]),
              redirect_stderr(StringIO()), self.assertRaises(SystemExit)):
            tracks.main()

    def test_locked_inputs_exclude_geometry_overrides(self):
        for args in [["zero", "--frames", "120"], ["live", "--frames", "120"], ["live", "game720.yuv"],
                     ["live", "--format", "1280x720@60"]]:
            with (self.subTest(args=args), redirect_stderr(StringIO()),
                  patch("sys.argv", ["tracks", args[0], "quality", "--split", "dev", *args[1:]]),
                  self.assertRaises(SystemExit) as exc):
                tracks.main()
            self.assertEqual(exc.exception.code, 2)

    def test_locked_extension_selection_is_development_only(self):
        args = ["tracks", "live", "quality", "--input", "mini-metro", "--split"]
        with (patch("sys.argv", [*args, "dev", "--half-rate"]), redirect_stdout(StringIO()),
              patch.object(tracks, "check_control_version"),
              patch.object(tracks, "locked_inputs", return_value=[]) as inputs):
            tracks.main()
        self.assertEqual(inputs.call_args.args[2], {"mini-metro"})
        with (patch("sys.argv", [*args, "dev", "--input", "typo"]), redirect_stderr(StringIO()) as err,
              self.assertRaises(SystemExit)):
            tracks.main()
        self.assertIn("typo", err.getvalue())
        for split in ["test", "validation"]:
            with (patch("sys.argv", [*args, split]), redirect_stderr(StringIO()), self.assertRaises(SystemExit)):
                tracks.main()

    def test_zero_uses_locked_width_and_exact_frame_rate(self):
        args = ["tracks", "zero", "quality", "--execution", "fixed4", "--split", "dev", "--openh264", "ohbench",
                "--preset", "mac-v1"]
        output = StringIO()
        with TemporaryDirectory() as tmp, patch.dict(os.environ, {"WMEDIA_CORPUS_DIR": tmp}, clear=True):
            src = Path(tmp) / "crop.yuv"
            src.write_bytes(bytes(80 * 64 * 3 // 2 * 41))
            inputs = [(src, 80, 64, Fraction(30000, 1001), 41)]
            with (patch("sys.argv", args), redirect_stdout(output),
                  patch.object(tracks, "locked_inputs", return_value=inputs),
                  patch.object(tracks, "measure", return_value=[]) as run):
                tracks.main()
            self.assertEqual(run.call_count, 8)
            config = run.call_args.args[0]
            self.assertEqual(config.tools, "modes")
            self.assertEqual(config.encoder_env["WMEDIA_BENCH_FAST_SEARCH_QP"], "27")
            params = dict(width=80, fps=Fraction(30000, 1001), frames=41)
            ref = tracks.command(config, src, 64, 1000000, False, **params)
            self.assertEqual(ref[2:], [64, 1000000, 41, 80, 30000, 1001])
            enc = tracks.command(config, src, 64, 1000000, True, **params)
            self.assertEqual(enc[7], "80x64@30000/1001")
            fixed = tracks.command(config, src, 720, 1000000, False, width=1280, fps=60, frames=120)
            self.assertEqual(fixed[2:], [720, 1000000, 120])

    def test_presets_are_isolated(self):
        with patch.dict(os.environ, {"PATH": "test"}, clear=True):
            for mode, count in [("zero", 12), ("live", 24), ("recording", 14)]:
                _, env = tracks.preset("mac-v1", mode)
                self.assertEqual(len(env), count + 1)
                self.assertEqual(env["PATH"], "test")
            key = "WMEDIA_BENCH_PAIRED_RMS"
            _, reduced = tracks.preset("mac-v1", "live", omit=["PAIRED_RMS"])
            self.assertNotIn(key, reduced)
            self.assertNotIn(key, os.environ)
            self.assertIn(key, tracks.preset("mac-v1", "live")[1])
            with self.assertRaisesRegex(ValueError, "no such option"):
                tracks.preset("mac-v1", "zero", omit=["PAIRED_RMS"])
            os.environ[key] = "1"
            with self.assertRaisesRegex(ValueError, "unset"):
                tracks.preset("mac-v1", "live")

    def test_lean_only_removes_the_declared_options(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(tracks.preset("mac-lean", "zero"),
                             tracks.preset("mac-v1", "zero", omit=["COARSE"]))
            omitted = ["B_PARTITION", "REPEAT_FEEDBACK", "ZERO_MVD_QP"]
            self.assertEqual(tracks.preset("mac-lean", "live"),
                             tracks.preset("mac-v1", "live", omit=omitted))
            with self.assertRaisesRegex(ValueError, "does not include recording"):
                tracks.preset("mac-lean", "recording")

    def test_refresh_adds_only_zero_abr_protection(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(tracks.preset("mac-refresh", "zero", omit=["VBV_SKIP"]),
                             tracks.preset("mac-v1", "zero"))
            self.assertEqual(tracks.preset("mac-refresh", "zero")[1]["WMEDIA_BENCH_VBV_SKIP"],
                             "25,46,128,reserve")
            with self.assertRaisesRegex(ValueError, "does not include live"):
                tracks.preset("mac-refresh", "live")

    def test_live_adds_only_b_intra_and_transition_credit(self):
        with patch.dict(os.environ, {}, clear=True):
            tools, options = tracks.preset("mac-v1", "live")
            self.assertEqual(options["WMEDIA_BENCH_LIVE_TRANSITIONS"], "1")
            options.update(WMEDIA_BENCH_B_INTRA="1", WMEDIA_BENCH_LIVE_TRANSITIONS="credit")
            self.assertEqual(tracks.preset("mac-live", "live"), (tools, options))
            with self.assertRaisesRegex(ValueError, "does not include recording"):
                tracks.preset("mac-live", "recording")

    def test_recording_preserves_the_original_queue_and_motion_structure(self):
        with patch.dict(os.environ, {}, clear=True):
            tools, options = tracks.preset("mac-v1", "recording")
            options.update(WMEDIA_BENCH_B_INTRA="1", WMEDIA_BENCH_INTRA_SATD="1",
                           WMEDIA_BENCH_PAIRED_RMS="1", WMEDIA_BENCH_SKIP_RDO="16,256,20")
            self.assertEqual(tracks.preset("mac-recording", "recording"), (tools, options))
            with self.assertRaisesRegex(ValueError, "does not include live"):
                tracks.preset("mac-recording", "live")

    def test_dev3_keeps_zero_and_isolates_buffered_changes(self):
        with patch.dict(os.environ, {}, clear=True):
            for mode in tracks.MODES:
                with self.subTest(mode=mode):
                    tools, options = tracks.preset("mac-dev2", mode)
                    if mode != "zero":
                        options.update(WMEDIA_BENCH_SEARCH="4,16,180",
                                       WMEDIA_BENCH_TEMPORAL_SEED="3",
                                       WMEDIA_BENCH_TREE_ALLOCATION="log")
                    if mode == "live":
                        options.update(WMEDIA_BENCH_LIVE_IDR_BUDGET="1")
                    if mode == "recording":
                        options.update(WMEDIA_BENCH_B_QP="6,0",
                                       WMEDIA_BENCH_INTER8_RATE="16,local",
                                       WMEDIA_BENCH_INTER4_TRELLIS="1")
                    self.assertEqual(tracks.preset("mac-dev3", mode), (tools, options))

    def test_dev2_keeps_all_other_mode_settings(self):
        with patch.dict(os.environ, {}, clear=True):
            for mode, base in (("zero", "mac-angles"), ("live", "mac-live"),
                               ("recording", "mac-recording")):
                with self.subTest(mode=mode):
                    tools, options = tracks.preset(base, mode)
                    if mode == "zero":
                        options.update(WMEDIA_BENCH_ABR="43,60,6,60,overshoot",
                                       WMEDIA_BENCH_RESIDUAL_SKIP="1")
                    else:
                        options["WMEDIA_BENCH_INTRA_PROBE"] = "12,0,rdo"
                    self.assertEqual(tracks.preset("mac-dev2", mode), (tools, options))

    def test_angles_changes_only_directional_intra(self):
        with patch.dict(os.environ, {}, clear=True):
            tools, options = tracks.preset("mac-spatial", "zero")
            self.assertEqual(tracks.preset("mac-angles", "zero"), (tools + "-angles", options))
            with self.assertRaisesRegex(ValueError, "does not include live"):
                tracks.preset("mac-angles", "live")

    def test_spatial_adds_only_the_unconditional_cavlc_probe(self):
        with patch.dict(os.environ, {}, clear=True):
            self.assertEqual(tracks.preset("mac-spatial", "zero", omit=["INTRA_PROBE"]),
                             tracks.preset("mac-refresh", "zero"))
            self.assertEqual(tracks.preset("mac-spatial", "zero")[1]["WMEDIA_BENCH_INTRA_PROBE"],
                             "12,0")

    def test_mbtree_diagnostic_changes_only_the_reference_switch(self):
        for mode, point in (("live", 500000), ("recording", 27)):
            self.args.mode = mode
            self.args.test = "quality"
            for ours in (False, True):
                self.args.no_mbtree = False
                normal = tracks.command(self.args, "source", 720, point, ours,
                                        width=1280, fps=30, frames=120)
                self.args.no_mbtree = True
                variant = tracks.command(self.args, "source", 720, point, ours,
                                         width=1280, fps=30, frames=120)
                if not ours:
                    normal.insert(normal.index("--profile"), "--no-mbtree")
                self.assertEqual(variant, normal)
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "small.yuv"
            path.write_bytes(bytes(64 * 720 * 3 // 2 * 41))
            cmd = ["tracks", "live", "quality", str(path), "--format", "64x720@25",
                   "--frames", "41", "--side", "reference", "--half-rate", "--no-mbtree"]
            with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                  patch.object(tracks, "check_control_version"),
                  patch.object(tracks, "measure", return_value=[1]) as measure):
                tracks.main()
            measure.assert_called_once()
            args = measure.call_args.args
            self.assertTrue(args[0].no_mbtree)
            self.assertEqual(args[3:5], (500000, False))

    def test_mbtree_diagnostic_is_isolated_from_acceptance_and_other_controls(self):
        for mode, test, side, split, extra in (
                ("zero", "quality", "reference", "dev", []),
                ("live", "confirm", "reference", "dev", []),
                ("live", "quality", "both", "dev", []),
                ("recording", "quality", "candidate", "dev", []),
                ("live", "quality", "reference", "validation", []),
                ("recording", "quality", "reference", "test", []),
                ("recording", "quality", "reference", "dev", ["--flat-b"]),
                ("live", "quality", "reference", "dev", ["--no-bframes"])):
            cmd = ["tracks", mode, test, "--side", side, "--split", split, "--no-mbtree", *extra]
            with (self.subTest(cmd=cmd), patch("sys.argv", cmd), redirect_stderr(StringIO()),
                  patch.object(tracks, "locked_inputs") as inputs, self.assertRaises(SystemExit)):
                tracks.main()
            inputs.assert_not_called()

    def test_half_rate_stays_separate_from_acceptance(self):
        with self.assertRaisesRegex(ValueError, "ABR"):
            tracks.ladder("recording", 720, half_rate=True)
        self.assertEqual(tracks.ladder("live", 1080, half_rate=True), [1_000_000])
        self.assertEqual(tracks.ladder("live", 1080), [2_000_000, 4_000_000, 8_000_000, 16_000_000])
        with TemporaryDirectory() as tmp:
            for height, bitrate in ((720, 500_000), (1080, 1_000_000)):
                path = Path(tmp) / "small.yuv"
                path.write_bytes(bytes(64 * height * 3 // 2 * 41))
                cmd = ["tracks", "zero", "quality", str(path), "--format", f"64x{height}@25",
                       "--frames", "41", "--side", "candidate", "--half-rate"]
                with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                      patch.object(tracks, "measure", return_value=[1]) as measure):
                    tracks.main()
                measure.assert_called_once()
                self.assertEqual(measure.call_args.args[3], bitrate)
        for args in (["recording", "quality"], ["zero", "confirm"],
                     ["live", "quality", "--split", "validation"], ["live", "quality", "--split", "test"]):
            with (patch("sys.argv", ["tracks", *args, "--half-rate"]), redirect_stderr(StringIO()),
                  patch.object(tracks, "locked_inputs") as inputs, self.assertRaises(SystemExit)):
                tracks.main()
            inputs.assert_not_called()

    def test_crf_tail_repeats_the_endpoint_only_in_development_quality(self):
        self.assertEqual(tracks.ladder("recording", 1080), [22, 27, 32, 37])
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "small.yuv"
            path.write_bytes(bytes(64 * 64 * 3 // 2 * 41))
            cmd = ["tracks", "recording", "quality", str(path), "--format", "64x64@25",
                   "--frames", "41", "--side", "candidate", "--crf-tail"]
            with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                  patch.object(tracks, "measure", return_value=[1]) as measure):
                tracks.main()
            self.assertEqual([call.args[3:5] for call in measure.call_args_list],
                             [(37, True), (42, True), (47, True)])
        for mode, test, side, split in (("live", "quality", "candidate", "dev"),
                                       ("recording", "confirm", "candidate", "dev"),
                                       ("recording", "quality", "both", "dev"),
                                       ("recording", "quality", "candidate", "validation"),
                                       ("recording", "quality", "candidate", "test")):
            args = ["tracks", mode, test, "--side", side, "--split", split, "--crf-tail"]
            with (patch("sys.argv", args), redirect_stderr(StringIO()),
                  patch.object(tracks, "locked_inputs") as inputs, self.assertRaises(SystemExit)):
                tracks.main()
            inputs.assert_not_called()

    def test_keep_going_emits_no_placeholder_and_still_fails(self):
        with TemporaryDirectory() as tmp:
            source = Path(tmp) / "small.yuv"
            source.write_bytes(bytes(64 * 64 * 3 // 2 * 41))
            cmd = ["tracks", "live", "quality", str(source), "--format", "64x64@25",
                   "--frames", "41", "--side", "candidate"]
            out, err = StringIO(), StringIO()
            with (patch("sys.argv", cmd + ["--keep-going"]),
                  patch.object(tracks, "measure", side_effect=[ValueError("vbv"), [2], [4], [8]]),
                  redirect_stdout(out), redirect_stderr(err),
                  self.assertRaisesRegex(SystemExit, "1 measurements failed")):
                tracks.main()
            self.assertEqual(out.getvalue().splitlines()[1:], ["2", "4", "8"])
            self.assertIn("FAILED_POINT live small 1000000 wmedia 0 vbv", err.getvalue())
            with (patch("sys.argv", cmd), redirect_stdout(StringIO()),
                  patch.object(tracks, "measure", side_effect=ValueError("vbv")) as measure,
                  self.assertRaisesRegex(ValueError, "vbv")):
                tracks.main()
            measure.assert_called_once()

    def test_native_geometry_is_shared_by_both_encoders(self):
        def command(ours, width, fps):
            return tracks.command(self.args, "source", 1080, 8000000, ours,
                                  width=width, fps=fps, frames=600)
        self.assertEqual(command(True, 1920, 60)[7:9], [1080, 600])
        self.assertEqual(command(True, 2340, 30)[7:9], ["2340x1080@30", 600])
        ref = command(False, 2340, 30)
        for flag, value in [("--fps", 30), ("--frames", 600), ("--input-res", "2340x1080")]:
            self.assertEqual(ref[ref.index(flag)+1], value)
        fps = Fraction(30000, 1001)
        self.assertEqual(command(True, 1920, fps)[7], "1920x1080@30000/1001")
        ref = command(False, 1920, fps)
        self.assertEqual(str(ref[ref.index("--fps")+1]), "30000/1001")

    def test_ffmpeg_live_reference(self):
        self.args.ffmpeg_x264 = True
        fps = Fraction(30000, 1001)
        ref = tracks.command(self.args, "source", 720, 4000000, False,
                             width=1280, fps=fps, frames=120)
        self.assertEqual(ref[0], "ffmpeg")
        for flag, value in [("-framerate", fps), ("-video_size", "1280x720"),
                            ("-frames:v", 120), ("-threads:v", 4), ("-g", 60),
                            ("-preset", "veryfast"), ("-profile:v", "high"),
                            ("-c:v", "libx264"), ("-b:v", 4000000),
                            ("-maxrate", 4000000), ("-bufsize", 4000000)]:
            self.assertEqual(ref[ref.index(flag)+1], value)
        for mode, extra in [("zero", []), ("recording", []), ("live", ["--flat-b"]),
                            ("live", ["--no-bframes"])]:
            with (patch("sys.argv", ["tracks", mode, "quality", "--ffmpeg-x264", *extra]),
                  redirect_stderr(StringIO()) as err, self.assertRaises(SystemExit)):
                tracks.main()
            self.assertIn("--ffmpeg-x264 requires Live", err.getvalue())

    def test_child_process_accounting(self):
        with TemporaryDirectory() as tmp, redirect_stderr(StringIO()):
            fps, cpu, memory = tracks.timed([sys.executable, "-c", "print(42)"], Path(tmp), 1, 1)
            self.assertGreater(fps, 0)
            self.assertGreaterEqual(cpu, 0)
            self.assertGreater(memory, 0)
            self.assertEqual((Path(tmp) / "tool.log").read_text().strip(), "42")

    def test_single_point_repeat_keeps_all_three_pairs(self):
        with TemporaryDirectory() as tmp:
            source = Path(tmp) / "small.yuv"
            source.write_bytes(bytes(64 * 64 * 3 // 2 * 41))
            cmd = ["tracks", "live", "confirm", str(source), "--format", "64x64@25",
                   "--frames", "41", "--point"]
            with (patch("sys.argv", cmd + ["8000000"]), redirect_stdout(StringIO()),
                  patch.object(tracks, "check_control_version"),
                  patch.object(tracks, "measure", return_value=[1]) as measure):
                tracks.main()
            self.assertEqual([call.args[3:6] for call in measure.call_args_list],
                             [(8000000, ours, i // 2) for i, ours in
                              enumerate([False, True, True, False, False, True])])
            for args in [cmd + ["42"], cmd + ["8000000", "--side", "candidate"],
                         cmd + ["8000000", "--keep-going"], [*cmd[:2], "quality", *cmd[3:], "8000000"]]:
                with (patch("sys.argv", args), redirect_stderr(StringIO()), redirect_stdout(StringIO()),
                      patch.object(tracks, "measure") as measure, self.assertRaises(SystemExit)):
                    tracks.main()
                measure.assert_not_called()

    def test_format_parses_exact_native_rates(self):
        for rate in ("24", "25", "50", "24000/1001", "30000/1001", "60000/1001"):
            self.assertEqual(tracks.parse_format(f"1920x1080@{rate}"), (1920, 1080, Fraction(rate)))
        for bad in ("0", "29.97", "30/0", "0/1", "-25", "30/1/2", "2147483648", "1/4294967296"):
            with self.subTest(rate=bad), self.assertRaises(ValueError):
                tracks.parse_format(f"1920x1080@{bad}")

    def test_credit_is_spent_before_refill(self):
        rows = [{"packet_bytes": n} for n in (100, 3, 3, 4)]
        tracks.check_live_budget(rows, 800, 30)
        with self.assertRaisesRegex(ValueError, "decode index 1"):
            tracks.check_live_budget([rows[0], rows[-1]], 800, 30)

    def test_fractional_refill_survives_a_full_bucket(self):
        fps = Fraction(30000, 1001)
        # Refills are 39 then 40 bits. The first remainder survives saturation.
        rows = [{"packet_bytes": n} for n in (1, 149, 5)]
        tracks.check_live_budget(rows, 1192, fps)
        with self.assertRaisesRegex(ValueError, "decode index 1"):
            tracks.check_live_budget(rows[1:], 1192, fps)

    def test_fractional_rate_keeps_decimal_csv_and_exact_deadline(self):
        def run(cmd, cwd, frames, fps, *, env):
            self.assertIsNone(env)
            (cwd / "stream.264").write_bytes(bytes(410))
            with (cwd / "latency.csv").open("w") as f:
                writer = csv.writer(f)
                writer.writerow(["packet_bytes", "encode_ns", "latency_ns", "in_flight"])
                for i in range(frames):
                    writer.writerow([10, 10000000, 33366666 + (i == 0), 11])
            return [0, 0, 0]

        with patch.object(tracks, "timed", run):
            row = tracks.measure(self.args, Path("source"), 1080, 2000000, True, 0,
                                 width=1920, fps=Fraction(30000, 1001), frames=41)
        self.assertIsInstance(row[5], float)
        self.assertAlmostEqual(row[5], 2400/1001)
        self.assertEqual(row[13], 1)

    def test_measurement_uses_duration_and_nearest_ranks(self):
        def run(cmd, cwd, frames, fps, *, env):
            self.assertIsNone(env)
            self.assertEqual((frames, fps), (60, 30))
            (cwd / "stream.264").write_bytes(bytes(600))
            with (cwd / "latency.csv").open("w") as f:
                writer = csv.writer(f)
                writer.writerow(["packet_bytes", "encode_ns", "latency_ns", "in_flight"])
                for i in range(1, frames + 1):
                    writer.writerow([10, 10000000, i * 1000000, 11])
            return [0, 0, 0]

        with patch.object(tracks, "timed", run):
            row = tracks.measure(self.args, Path("source"), 590, 2000000, True, 0,
                                 width=1280, fps=30, frames=60)
        self.assertEqual(row[5], 2.4)
        self.assertEqual(row[10:14], [100, 57, 60, 27])


if __name__ == "__main__":
    unittest.main()
