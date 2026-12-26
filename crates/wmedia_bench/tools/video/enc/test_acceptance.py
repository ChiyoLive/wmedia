"""End-to-end evidence and resume checks using synthetic rows and the real BD integrator."""
from contextlib import redirect_stderr, redirect_stdout
from fractions import Fraction
from io import StringIO
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import acceptance
import cpu_load
import process
import report
import scorecard
import tracks

BD = process.binary("examples/track_bd")
if not BD.is_file():
    BD = BD.parents[2] / "debug" / "examples" / BD.name


@unittest.skipUnless(BD.is_file(), "build --example track_bd")
class AcceptanceTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)
        self.calls = []
        self.ratio = 1.1
        self.delay = 10
        self.interrupt = None
        self.patch(tracks, "check_control_version", return_value=None)
        self.patch(tracks, "selected_sources", return_value={"camera720": (Path("camera720.yuv"), 1280, 720,
                                                                           Fraction(60), 120)})
        self.patch(acceptance, "identity", side_effect=lambda args, manifest: {
            "schema": 2, "action": args.action, "slices": args.slices, "control": {"mode": args.mode, "inputs": manifest}})
        self.patch(tracks, "measure", side_effect=self.measure)
        self.patch(acceptance.live_delay, "cached_reference", return_value=(10, 11, "b"*64))
        self.patch(acceptance.live_delay.shutil, "which", return_value=__file__)
        self.patch(cpu_load.time, "sleep")
        self.patch(cpu_load, "host").return_value.background.return_value = 0

    def patch(self, target, name, **options):
        item = patch.object(target, name, **options)
        self.addCleanup(item.stop)
        return item.start()

    def measure(self, args, path, height, point, ours, pair, **kwargs):
        self.calls.append((args.test, point, ours))
        if self.interrupt == point:
            raise ValueError("simulated interruption")
        mode = args.mode
        depth = tracks.LOOKAHEAD[mode]
        gop = tracks.keyint(mode, kwargs["fps"])
        if ours:
            execution = f"wmedia/{args.workers}/{args.slices}/{depth}"
            if mode == "zero":
                execution += f"/{args.profile}"
            if getattr(args, "packet_observer", None):
                order = list(range(120))
                if self.delay == 11:
                    order[:2] = [1, 0]
                args.packet_observer([{"frame": i, "pts": pts, "in_flight": min(11, 120 - i)}
                                      for i, pts in enumerate(order)])
        elif args.openh264:
            execution = "openh264/auto/4/4/0"
        else:
            execution = f"x264/auto/12/4/{depth}/" + "a"*64
        rank = tracks.ladder(mode, height).index(point) + 1
        if mode == "recording":
            rank = 5 - rank
        values = dict(mode=mode, clip=path.stem, point=point, side="wmedia" if ours else "reference", pair=pair,
                      execution=f"{execution}/gop{gop}", kbps=1000*rank, filler_kbps=0, sha256=f"{point+int(ours):064x}")
        if args.test == "quality":
            values.update(psnr=30+rank, ssim=.80+rank*.01, vmaf=70+rank)
        else:
            values.update(wall_fps=50*(self.ratio if ours else 1), encode_fps=55, cpu_s_per_s=2,
                          rss_mib=3, p95_ms=12, p99_ms=15, late=0)
        return [values.get(k, "") for k in tracks.AUDITED_HEADER]

    def invoke(self, action, folder, *options, mode="zero"):
        argv = ["--input", "camera720", "--mode", mode, "--output", str(self.root / folder), "--bd", str(BD),
                "--workers", "4", *options]
        with redirect_stdout(StringIO()):
            acceptance.main(argv, "bench.py", action=action)
        return json.loads((self.root / folder / "outcome.json").read_text())

    def test_screen_is_not_a_pass_and_reuses_exactly_four_verified_controls(self):
        result = self.invoke("screen", "a")
        self.assertNotIn("accepted", result)
        self.assertEqual(result["first_speed_points"], 1)
        self.assertEqual(len(self.calls), 8 + 6)
        self.calls.clear()
        self.invoke("screen", "b", "--reference-run", str(self.root / "a"))
        self.assertEqual(len(self.calls), 4 + 6)
        self.assertTrue(all(ours for test, _, ours in self.calls if test == "quality"))
        (self.root / "a/quality.csv").write_text("corrupted")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            self.invoke("screen", "c", "--reference-run", str(self.root / "a"))

    def test_four_product_routes_keep_every_point_and_repeat(self):
        for folder, mode, extra, control in [("high", "zero", [], "x264"),
                                             ("baseline", "zero", ["--openh264", "wrapper"], "openh264"),
                                             ("live", "live", [], "x264"), ("medium", "recording", [], "x264")]:
            with self.subTest(route=folder):
                self.calls.clear()
                result = self.invoke("accept", folder, *extra, mode=mode)
                self.assertTrue(result["accepted"])
                score, = report.rows(self.root / folder / "scorecard.csv")
                self.assertEqual((score["status"], score["repeated"], score["control"]), ("PASS_BD_RATE", "4", control))
                self.assertEqual((score["timed"], score["points"], score["verified"]), ("4", "4", "4"))
                self.assertEqual(len(self.calls), 8 + 24*2 + (4 if mode == "live" else 0))

    def test_acceptance_reports_speed_and_delay_failures(self):
        for ratio, delay, reason in ((.89999, 10, "FAIL_SPEED"), (.90, 11, "FAIL_LATENCY")):
            with self.subTest(reason=reason):
                self.ratio, self.delay = ratio, delay
                with self.assertRaises(SystemExit) as exit_:
                    self.invoke("accept", reason, mode="live")
                self.assertEqual(exit_.exception.code, 1)
                score, = report.rows(self.root / reason / "scorecard.csv")
                self.assertEqual(score["status"], reason)

    def test_offline_score_requires_complete_unchanged_evidence_and_scope(self):
        def score(folder, *extra):
            with redirect_stdout(StringIO()) as out, redirect_stderr(StringIO()):
                scorecard.main([str(self.root / folder), "--bd", str(BD), *extra])
            return out.getvalue()

        self.invoke("screen", "s")
        with self.assertRaises(SystemExit):
            score("s")
        result = self.invoke("accept", "a")
        self.assertEqual(score("a"), (self.root / "a/scorecard.csv").read_text())
        with self.assertRaises(SystemExit):
            score("a", "--input", "another")
        outcome = self.root / "a/outcome.json"
        outcome.write_text(json.dumps(result | {"evidence": {}}))
        with self.assertRaisesRegex(ValueError, "incomplete run evidence"):
            score("a")
        outcome.write_text(json.dumps(result))
        (self.root / "a/timing.csv").write_text("altered")
        with self.assertRaisesRegex(ValueError, "SHA-256"):
            score("a")

    def test_resume_verifies_settings_and_skips_only_complete_pairs(self):
        self.interrupt = 2_000_000
        with self.assertRaisesRegex(ValueError, "interruption"):
            self.invoke("screen", "a")
        self.interrupt = None
        self.calls.clear()
        with self.assertRaisesRegex(ValueError, "resume"):
            self.invoke("screen", "a", "--slices", "2", "--resume")
        self.invoke("screen", "a", "--resume")
        self.assertEqual(len(self.calls), 6 + 6)
        with self.assertRaisesRegex(ValueError, "already complete"):
            self.invoke("screen", "a", "--resume")
