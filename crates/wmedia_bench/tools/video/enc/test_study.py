"""Check the public encoder comparison offline, without touching any cached media."""
from collections import Counter
from contextlib import redirect_stderr
import csv
from dataclasses import replace
from fractions import Fraction
from io import StringIO
import json
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import study
import study_latency
import study_report as export


class Study(unittest.TestCase):
    def setUp(self):
        src = study.encode.Input("clip", "f" * 64, Path("a.yuv"), 300, Fraction(30000, 1001), "1920x1080")
        self.case = study.Case(Path("bin"), src, "zero", "x264", "veryfast", 8_000_000, 1, 8)

    def test_only_the_study_opens_comparison(self):
        manifest = study.tracks.DEFAULT
        rows = study.inputs(manifest, "comparison", None)
        self.assertEqual(len({r["content_id"] for r in rows.values()}), 28)
        self.assertEqual(Counter(r["tags"].split(";")[0] for r in rows.values() if
                                 not r["tags"].startswith("extended;")),
                         dict.fromkeys(("call", "desktop", "action", "tactics", "cartoon", "detail", "broadcast"), 4))
        with self.assertRaises(ValueError):
            study.selection.clips("video", manifest, None, [next(iter(rows))])
        for split, names in [(None, None), ("validation", None), ("test", None),
                             ("dev", ["deadcore"]), ("comparison", ["deadcore", "deadcore"])]:
            with self.assertRaises(ValueError):
                study.inputs(manifest, split, names)

    def test_incompatible_measurements_fail_before_encoding(self):
        common = "--bin dir --output out --split comparison".split()
        for options in ["--mode live --streams 2", "--mode ip-base-abr --presets",
                        "--mode zero --rounds 2", "--mode recording --latency",
                        "--mode live --quality-only --latency", "--mode zero --match-vmaf 90",
                        "--mode recording --screen --match-vmaf 90", "--mode live --mode live"]:
            with redirect_stderr(StringIO()), self.assertRaises(SystemExit):
                study.main(common + options.split(), "test")

    def test_task_profiles_and_budget(self):
        for mode in study.PRODUCT:
            base = replace(self.case, mode=mode)
            cmd, _ = base.command()
            self.assertEqual(cmd[cmd.index("--keyint") + 1], "119" if mode == "recording" else "59")
            self.assertEqual(cmd[cmd.index("--profile") + 1], "baseline" if mode == "baseline" else "high")
            self.assertEqual("zerolatency" in cmd, mode in ("baseline", "zero"))
            self.assertNotIn("--threads", cmd)
        for streams, threads in [(2, "4"), (4, "2"), (8, "1"), (16, "1")]:
            case = replace(self.case, streams=streams)
            cmd, _ = case.command()
            self.assertEqual(cmd[cmd.index("--threads") + 1], threads)
            cmd, env = replace(case, engine="wmedia", preset="mac-dev4").command()
            self.assertEqual((env["WMEDIA_BENCH_WORKERS"], env["WMEDIA_BENCH_SLICES"]), (threads, threads))
            cmd, _ = replace(case, engine="openh264", preset="medium").command()
            self.assertEqual(cmd[-6:], ["study", "high", "abr", "medium", threads, "59"])

    def test_ip_has_a_single_encoder_worker_even_on_a_wide_host(self):
        for mode in study.IP:
            for engine, preset in study.variants(mode, False):
                case = replace(self.case, mode=mode, engine=engine, preset=preset, cpus=48)
                cmd, env = case.command()
                self.assertEqual((case.threads, case.keyint), (1, 60))
                self.assertEqual(env["RUSTY_THREADS"], "1")
                if engine == "x264":
                    for option in ("--slices", "--threads", "--ref"):
                        self.assertEqual(cmd[cmd.index(option) + 1], "1")
                    self.assertIn("--no-mbtree", cmd)
                if engine == "wmedia":
                    self.assertNotIn("WMEDIA_BENCH_WORKERS", env)
                    self.assertEqual(cmd[4], "-".join(mode.split("-")[:2]))

    def test_rusty_displays_both_batch_paths_and_only_one_streaming_path(self):
        for mode in ("zero", "live", "baseline", "recording"):
            presets = [p for e, p in study.variants(mode, False) if e == "rusty"]
            self.assertEqual(presets, ["fast", "gop"] if mode == "recording" else ["fast"])
            for preset in presets:
                case = replace(self.case, engine="rusty", mode=mode, preset=preset)
                cmd, env = case.command()
                self.assertEqual(env["RUSTY_THREADS"], "8")
                self.assertEqual(cmd[-5], "gop" if preset == "gop" else
                                 dict(baseline="zero", zero="live", live="live", recording="recording")[mode])
        self.assertEqual(len(list(study.variants("recording", True))), 15)

    def test_rate_ladder_and_match_do_not_extrapolate_results(self):
        self.assertEqual(study.ladder("ip-high-qp", 720), [22, 28, 34, 40])
        self.assertEqual(study.ladder("recording", 1080), [22, 27, 32, 37])
        self.assertEqual(study.ladder("live", 1080), [2_000_000, 4_000_000, 8_000_000, 16_000_000])

        def pick(values):
            return study.next_point({str(k): dict(vmaf=v, status="ok") for k, v in values.items()}, 90)
        self.assertEqual(pick({22: 95, 27: 85}), 24)
        self.assertEqual(pick({22: 85}), 17)
        self.assertEqual(pick({45: 98}), 47)
        for values in [{22: 90.5}, {12: 85}, {47: 92}, {23: 91, 24: 88}]:
            self.assertIsNone(pick(values))

    def test_ssim_is_linear_for_track_bd_and_vmaf_uses_every_picture(self):
        metrics = dict(ssim=20, psnr=35, vmaf=91)
        with patch.object(study.encode, "quality", return_value=metrics) as quality:
            result = study.quality(self.case.source, Path("out.264"))
        self.assertAlmostEqual(result["ssim"], .99)
        self.assertEqual(quality.call_args.kwargs["step"], 1)

    def test_packet_count_alone_cannot_certify_the_display_frames(self):
        frames = self.case.source.frames
        video = dict(width=1920, height=1080, pix_fmt="yuv420p", has_b_frames=1)
        with patch.object(study.subprocess, "run") as probe:
            probe.return_value.stderr = ""
            for observed in ("299", "N/A", None, "301", "300"):
                probe.return_value.stdout = json.dumps(dict(
                    streams=[dict(video, nb_read_frames=observed)], packets=[{"size": "5"}] * frames))
                if observed != "300":
                    with self.assertRaisesRegex(ValueError, "FFprobe decoded"):
                        study.decoded_stream(Path("x.264"), self.case.source)
                else:
                    self.assertEqual(study.decoded_stream(Path("x.264"), self.case.source), ([5] * frames, 1, 300))
        self.assertIn("-count_frames", probe.call_args.args[0])

    def test_paced_deadlines_include_a_slow_stream(self):
        stats = study_latency.summarize([[.01] * 100, [.01] * 98 + [.04, .06]], 30)
        self.assertEqual((stats["late"], stats["samples"], stats["p99"], stats["worst_late"]), (2, 200, 10, .02))
        with self.assertRaises(ValueError):
            study_latency.summarize([[-1]], 60)
        group = dict(clip="a", mode="zero", streams=2, point=1, frames=100, fps="30")
        trial = dict.fromkeys(export.SPEED, 60)
        q = dict(status="ok", rc="abr", slices=100)
        self.assertEqual(export.point(group, "x", q, [trial], [stats])["realtime"], 0)
        with self.assertRaises(ValueError):
            export.point(group, "x", q, [trial], [dict(stats, samples=199)])

    def test_memory_probe_verifies_the_stream_and_reports_mib(self):
        def measure(command, **kwargs):
            self.assertEqual(command[:5], ["/usr/bin/time", "-f", "%M", "-o", "peak"])
            cwd = kwargs["cwd"]
            (cwd / "peak").write_text("8192\n")
            (cwd / "stream.264").write_bytes(b"checked")

        case = replace(self.case, engine="rusty", preset="fast")
        with patch.object(export.subprocess, "run", side_effect=measure):
            with self.assertRaisesRegex(ValueError, "changed the verified stream"):
                export.isolated_rss(case, dict(sha256="invalid"))
            with patch.object(export.corpus, "digest", return_value="valid"):
                self.assertEqual(export.isolated_rss(case, dict(sha256="valid")), 8)

    def test_total_fps_cannot_mask_a_slow_stream_in_one_trial(self):
        group = dict(clip="a", mode="zero", streams=2, point=1, frames=100, fps="30")
        trial = dict.fromkeys(export.SPEED, 65)
        trials = [dict(trial, slowest=rate) for rate in (31, 29, 32)]
        stats = study_latency.summarize([[.01] * 100] * 2, 30)
        q = dict(status="ok", rc="abr", slices=100)
        row = export.point(group, "x", q, trials, [stats] * 3)
        self.assertEqual((row["fps"], row["slowest"], row["min_slowest"], row["realtime"]), (65, 31, 29, 0))
        trials[1]["slowest"] = 30
        self.assertEqual(export.point(group, "x", q, trials, [stats] * 3)["realtime"], 1)


class Evidence(unittest.TestCase):
    def setUp(self):
        tmp = TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.path = Path(tmp.name)
        self.locked = study.inputs(study.tracks.DEFAULT, "comparison", ["deadcore"])
        src = self.locked["deadcore"]
        self.engines = [f"{e}-{v}" for e, v in study.variants("zero", False)]
        self.group = dict(clip="deadcore", mode="zero", streams=1, point=8000000, timed=True, paced=False,
                          frames=300, fps="30", size="1920x1080", content="deadcore", input_sha256=src["pixel_sha256"],
                          split="comparison", category="game", tags=src["tags"], engines=self.engines)
        q = dict(kbps=1050, psnr=31, ssim=.95, vmaf=81, sha256="e" * 64, rc="abr", slices=300,
                 status="ok", debt=300, first_over=0, sps="640c28", idrs=5, threads=1, lookahead=0,
                 decoded=300)
        self.quality = {name: q.copy() for name in self.engines}
        self.trials = [dict(key=engine, trial=i+1, **dict.fromkeys(export.SPEED, 15+i))
                       for i in range(3) for engine in (self.engines if i != 1 else reversed(self.engines))]
        study.save(self.path / "run.json", dict(protocol=study.PROTOCOL, drivers={"study": "test"},
                                               cpu="test", rounds=3))
        self.record = self.path / "deadcore.zero.1.8000000.json"
        study.save(self.record, dict(group=self.group, quality=self.quality, trials=self.trials))
        self.load = self.path / "load-1.csv"
        self.load.write_text("mode,clip,point,before_cores,background_cores,peak_run_cores,accepted\n"
                             "zero,deadcore,8000000,0,0,0,1\n")

    def read(self, screen=True):
        return export.read([self.path], self.locked, screen)

    def test_single_worker_exports_name_the_actual_tool_set(self):
        path = self.path / "serial.csv"
        export.write(path, export.SUMMARY, [
            dict(mode=m, encoder="wmedia-mac-dev4") for m in ("ip-high-abr", "zero")])
        with path.open() as f:
            self.assertEqual([r["encoder"] for r in csv.DictReader(f)], ["wmedia-modes", "wmedia-mac-dev4"])

    @patch.object(export.sys, "platform", "linux")
    @patch.object(export.subprocess, "check_output", return_value="GNU time")
    @patch.object(study, "provenance", return_value={"cpu": "same"})
    @patch.object(export.selection, "checked_path", return_value=Path("source"))
    @patch.object(export, "isolated_rss", return_value=35.5)
    def test_memory_replay_reuses_identical_points_and_rejects_mixed_builds(self, measure, *_):
        args = SimpleNamespace(memory_bin=self.path, root=self.path, runs=[self.path])
        machine = dict(cpu="same", rounds=3, cpus=8)
        _, _, _, groups = self.read()
        row = dict(clip="deadcore", mode="zero", streams=1, point=8000000, encoder="rusty-fast")
        rows = [dict(row, fps=10), dict(row, fps=12), dict(row, fps=30, streams=2), row]
        with self.assertRaisesRegex(ValueError, "same machine"):
            export.memory(args, dict(machine, cpu="other"), self.locked, groups, rows)
        measure.assert_not_called()
        export.memory(args, machine, self.locked, groups, rows)
        measure.assert_called_once()
        self.assertEqual([r.get("isolated_rss_mib") for r in rows], [35.5, 35.5, None, None])
        self.assertEqual([r.get("fps") for r in rows], [10, 12, 30, None])

    @patch.object(export.sys, "platform", "linux")
    @patch.object(export.subprocess, "check_output", return_value="GNU time")
    @patch.object(study, "provenance", return_value={"cpu": "same"})
    @patch.object(export.selection, "checked_path", return_value=Path("source"))
    @patch.object(export, "isolated_rss", return_value=41)
    def test_memory_replay_uses_the_measured_quantizer_for_a_quality_match(self, measure, *_):
        args = SimpleNamespace(memory_bin=self.path, root=self.path, runs=[self.path])
        machine = dict(cpu="same", rounds=3, cpus=8)
        proof = dict(status="ok", sha256="b" * 64)
        study.save(self.path / "deadcore.match.json", {"extra": {"rusty-fast": {"29": proof}}})
        groups = {("deadcore", "recording", 1): {"rusty-fast": {27: {}}}}
        row = dict(clip="deadcore", mode="recording", streams=1, point=29, encoder="rusty-fast", fps=60)
        export.memory(args, machine, self.locked, groups, [row])
        case, checked = measure.call_args.args
        self.assertEqual((case.point, case.rc, checked, row["isolated_rss_mib"]), (29, "qp", proof, 41))

    def test_summary_requires_verified_inputs_load_and_complete_pairs(self):
        _, points, _, _ = self.read()
        self.assertEqual([p["fps"] for p in points], [16] * 4)
        with self.assertRaisesRegex(ValueError, "incomplete ladder"):
            self.read(False)
        with self.assertRaisesRegex(ValueError, "duplicate"):
            export.read([self.path] * 2, self.locked, True)
        self.load.write_text(self.load.read_text().replace(",0,0,0,1", ",0,3,3,1"))
        with self.assertRaisesRegex(ValueError, "load acceptance"):
            self.read()
        self.load.unlink()
        with self.assertRaisesRegex(ValueError, "load acceptance"):
            self.read()

    def test_summary_rejects_wrong_hash_order_and_incomplete_trials(self):
        for trials in [self.trials[1:], self.trials[::-1]]:
            study.save(self.record, dict(group=self.group, quality=self.quality, trials=trials))
            with self.assertRaisesRegex(ValueError, "trials"):
                self.read()
        study.save(self.record, dict(group=dict(self.group, input_sha256="a" * 64),
                                    quality=self.quality, trials=self.trials))
        with self.assertRaisesRegex(ValueError, "locked study input"):
            self.read()

    def test_report_rejects_checkpoints_from_before_independent_decode_counts(self):
        path = self.path / "run.json"
        run = json.loads(path.read_text())
        study.save(path, dict(run, protocol=1))
        with self.assertRaisesRegex(ValueError, "incompatible study runs"):
            self.read()

    def test_short_decode_cannot_contribute_speed_or_quality(self):
        name = "rusty-fast"
        self.quality[name] = dict(rc="abr", status="failed", error="FFprobe decoded 299 pictures, expected 300")
        trials = [r for r in self.trials if r["key"] != name]
        study.save(self.record, dict(group=self.group, quality=self.quality, trials=trials))
        run, points, matches, groups = self.read()
        rows = list(export.summary(run, groups, points, [], matches, self.locked, True))
        failed, = (r for r in rows if r["encoder"] == name)
        self.assertEqual((failed["status"], failed["points"], failed["failed_points"]), ("failed", 0, "8000000"))
        for field in ("decoded", "kbps", "vmaf", "fps", "p99_ms"):
            self.assertNotIn(field, failed)
        study.save(self.record, dict(group=self.group, quality=self.quality, trials=self.trials))
        with self.assertRaisesRegex(ValueError, "trials"):
            self.read()

    def test_report_checks_the_rate_control_debt_and_single_worker(self):
        name = self.engines[0]
        q = self.quality[name]
        for changed in (dict(rc="crf"), dict(debt=-1), dict(debt=0), dict(first_over=300), dict(decoded=299)):
            with self.assertRaises(ValueError):
                export.check_quality(dict(q, **changed), self.group, name)
        group = dict(self.group, mode="ip-high-abr")
        self.assertTrue(export.check_quality(q, group, name))
        for changed in (dict(threads=2), dict(slices=600), dict(lookahead=1)):
            with self.assertRaisesRegex(ValueError, "single-worker"):
                export.check_quality(dict(q, **changed), group, name)

    def test_failed_reference_keeps_the_denominator(self):
        self.quality["x264-veryfast"] = dict(rc="abr", status="failed", error="missing packet")
        group = {k: {1: v} for k, v in self.quality.items()}
        rows = list(export.curves(None, {("deadcore", "zero", 1): group}))
        self.assertEqual(len(rows), 3)
        self.assertTrue(all(r["vmaf_pct"] == "n/a" for r in rows))
        self.assertTrue(all(r["vmaf_status"] == "reference_failed" for r in rows))

    def test_coverage_uses_the_actual_shared_quality_range(self):
        def curve(*values):
            return {i: dict(vmaf=q, kbps=(i+1)*100, status="ok") for i, q in enumerate(values)}

        base = curve(60, 70, 80, 90)
        self.assertEqual(export.vmaf_range(base, curve(75, 80, 85, 95)), ("ok", 50))
        self.assertEqual(export.vmaf_range(base, curve(90, 91, 92, 93)), ("disjoint", 0))
        self.assertEqual(export.vmaf_range(base, curve(60, 80, 80, 90)), ("candidate_nonmonotonic", None))
        self.assertEqual(export.vmaf_range(curve(60, 80, 70, 90), base), ("reference_nonmonotonic", None))

    def test_summary_keeps_the_anchor_and_budget_across_the_ladder(self):
        run, points, matches, groups = self.read()
        key = "deadcore", "zero", 1
        for data in groups[key].values():
            for p in (2, 4, 16):
                data[p * 1_000_000] = dict(data[8_000_000], debt=0)
        groups[key][self.engines[0]][4_000_000] = dict(status="failed", error="budget")
        rates = [dict(clip="deadcore", mode="zero", streams=1, encoder=self.engines[0],
                      reference="x264-veryfast", vmaf_pct="n/a")]
        points.extend(dict(p, point=2_000_000) for p in points.copy())
        rows = list(export.summary(run, groups, points, rates, matches, self.locked, False))
        self.assertEqual(len(rows), 4)
        self.assertEqual([r["points"] for r in rows], [3, 4, 4, 4])
        self.assertEqual([r["failed_points"] for r in rows], ["4000000", "", "", ""])
        self.assertEqual(rows[0]["status"], "ok")
        self.assertEqual(rows[0]["vmaf_pct"], "n/a")
        self.assertTrue(all(r["overdrafts"] == 1 and r["peak_debt_bits"] == 300 for r in rows))

    def test_unmatched_offline_is_visible_and_cannot_be_relabelled_as_a_match(self):
        path = self.path / "deadcore.match.json"
        record = dict(target=90, extra={}, selected={}, trials=[])
        study.save(path, record)
        data = {name: {27: q} for name, q in self.quality.items()}
        entries = list(export.matched(path, self.group, data, 3, Counter()))
        self.assertEqual([r["status"] for r in entries], ["unmatched"] * 4)
        q = self.quality[self.engines[0]]
        q["vmaf"] = 90
        with self.assertRaisesRegex(ValueError, "closest measured"):
            list(export.matched(path, self.group, data, 3, Counter()))
