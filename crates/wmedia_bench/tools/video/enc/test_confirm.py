"""Exercise interrupted comparisons and a replay without touching corpus media."""
from contextlib import redirect_stdout, redirect_stderr
from io import StringIO
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

import _common  # noqa: F401
import confirm
from cpu_load import BusyHost
import tracks


class ConfirmTests(unittest.TestCase):
    def test_retries_only_busy_hosts_and_keeps_timeouts(self):
        guard = Mock()
        guard.run.side_effect = [BusyHost("timeout"), ["ok"], RuntimeError("failure")]
        with tempfile.TemporaryDirectory() as tmp, redirect_stderr(StringIO()):
            log = Path(tmp) / "busy.log"
            self.assertEqual(confirm.guarded(guard, (), None, 1, log), ["ok"])
            self.assertEqual(log.read_text(), "timeout\n")
            with self.assertRaisesRegex(RuntimeError, "failure"):
                confirm.guarded(guard, (), None, 1, log)
            self.assertEqual(guard.run.call_count, 3)

    def test_hash_checks_allow_variation_only_in_x264(self):
        src = Path("clip.yuv"), 1920, 1080, 60, 120
        verified = {"reference": "ref", "wmedia": "same"}

        def measure(args, path, h, p, ours, pair, **kw):
            return [args.mode, "clip", p, "wmedia" if ours else "reference", pair,
                    "same" if ours else "varies"]
        with patch.object(tracks, "measure", measure):
            args = SimpleNamespace(mode="zero", openh264=Path("ohbench"))
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                list(confirm.measurements(args, src, 2000000, verified))
            args.openh264 = None
            self.assertEqual(len(list(confirm.measurements(args, src, 2000000, verified))), 6)
            rows = list(confirm.measurements(SimpleNamespace(mode="live"), src, 2000000, verified))
            recording = list(confirm.measurements(SimpleNamespace(mode="recording"), src, 27, verified))
            self.assertEqual([r[2] for r in recording], [27] * 6)
            self.assertEqual([r[3] for r in rows], ["reference", "wmedia", "wmedia",
                                                    "reference", "reference", "wmedia"])
            verified["wmedia"] = "wrong"
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                list(confirm.measurements(SimpleNamespace(mode="recording"), src, 27, verified))
            with self.assertRaisesRegex(ValueError, "hash mismatch"):
                list(confirm.measurements(SimpleNamespace(mode="live"), src, 2000000, verified))

    def test_accepted_group_is_verified_again_on_resume(self):
        key = ("zero", "demo", 1000000)
        entries = [dict(mode="zero", clip="demo", point="1000000", side=s, sha256=s)
                   for s in ("reference", "wmedia")]
        curves = [dict(mode="zero", clip="demo", psnr_percent="0", ssim_percent="0", vmaf_percent="0")]
        timed = [dict(entries[i], pair=str(j//2), wall_fps="100", cpu_s_per_s="1",
                      rss_mib="1", p95_ms="1", p99_ms="1") for j, i in enumerate((0, 1, 1, 0, 0, 1))]
        with tempfile.TemporaryDirectory() as tmp, redirect_stdout(StringIO()):
            folder = Path(tmp)
            stage = folder / ".runs/timing"
            stage.mkdir(parents=True)
            path = stage / "zero-demo-1000000.csv"
            confirm.write(path, tracks.HEADER, ([r.get(k, "") for k in tracks.HEADER] for r in timed))
            path.with_suffix(".0.load").write_text(
                "mode,clip,point,before_cores,background_cores,peak_run_cores,accepted\n"
                "zero,demo,1000000,0.7,1.2,1.3,0\nzero,demo,1000000,0.7,0.8,0.9,1\n")
            args = (folder, "timing", [key], {}, {}, {}, entries, curves, 0)
            self.assertEqual(confirm.sweep(*args)[key]["speed_point_ok"], 1)
            self.assertEqual(len((folder / "timing-load.csv").read_text().splitlines()), 3)
            entries[0]["sha256"] = "changed"
            with self.assertRaisesRegex(ValueError, "differs"):
                confirm.sweep(*args)
