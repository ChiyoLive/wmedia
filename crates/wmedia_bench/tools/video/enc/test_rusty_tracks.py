"""Check the full-track external control without downloading media or running an encoder."""
import csv
from fractions import Fraction
from pathlib import Path
import subprocess
import tempfile
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import rusty_tracks as rusty
import tracks


def headers(slices, high=True):
    text = f"profile_idc 01 = {100 if high else 66}\nentropy_coding_mode_flag 1 = {int(high)}\n"
    for kind in slices:
        text += (f"Packet: 3 bytes\nnal_unit_type 00101 = {5 if kind == 'I' else 1}\n"
                 f"first_mb_in_slice 1 = 0\nslice_type 1 = {'PBI'.index(kind) + 5}\n")
    return text


class RustyTracks(unittest.TestCase):
    def test_streaming_and_batch(self):
        self.assertEqual(rusty.inspect(headers("IPBI"), "recording", 4, 3), ([3] * 4, 2, 1))
        self.assertEqual(rusty.inspect(headers("IP", False), "zero", 2, 2), ([3] * 2, 1, 0))
        self.assertEqual(rusty.inspect(headers("I" + "P" * 60), "recording", 61, 120)[1], 1)
        for text, mode, count in [
            (headers("IPB"), "live", 3), (headers("IP"), "zero", 2),
            (headers("IP"), "live", 1), (headers("PI"), "recording", 2),
            (headers("I" + "P" * 60), "recording", 61),
        ]:
            with self.assertRaises(ValueError):
                rusty.inspect(text, mode, count, 60)

    def test_rates_budget_and_hash(self):
        def run(cmd, cwd, n, fps, *, env):
            self.assertEqual(cmd[-4:], ["live", "quality", "abr", 24])
            self.assertEqual(env["RUSTY_THREADS"], "4")
            (cwd / "stream.264").write_bytes(b"abcdef")
            (cwd / "latency.csv").write_text("packet_bytes\n3\n3\n")
            return [100, 1, 10]

        src = Path("test.yuv"), 640, 480, Fraction(2), 2
        args = Path("control"), src, "live", "quality", 24
        trace = subprocess.CompletedProcess([], 0, stderr=headers("IP"))
        with (patch.object(tracks, "timed", run), patch.object(subprocess, "run", return_value=trace),
              patch.object(tracks, "verify", return_value=[39, 0.9, 96])):
            row = dict(zip(rusty.QUALITY, rusty.control(*args), strict=True))
            self.assertEqual((row["first_over"], row["peak_debt_bits"]), (1, 12))
            self.assertEqual((row["wall_fps"], row["kbps"]), ("", 0.048))
            speed = dict(zip(tracks.HEADER, rusty.control(*args, expected=row["sha256"]), strict=True))
            self.assertEqual((speed["wall_fps"], speed["psnr"]), (100, ""))
            with self.assertRaises(ValueError):
                rusty.control(*args, expected="wrong")

    def test_pins_and_complete_ladders(self):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "baseline.csv"
            rows = [dict(mode="live", clip="mini", point=p, side="wmedia", pair=0, kbps=p/1000,
                         psnr=40, ssim=0.9, vmaf=90, sha256="a" * 64)
                    for p in [500000, *tracks.ladder("live", 720)]]
            manifest = {"mini": {"height": 720}}
            def write(records):
                with path.open("w", newline="") as f:
                    out = csv.DictWriter(f, tracks.HEADER)
                    out.writeheader()
                    out.writerows(records)

            write(rows)
            self.assertEqual(len(rusty.baseline(path, "live", manifest)), 5)
            rusty.pin(Path(tmp), ["live"], [path])
            for records in [rows[:-1], rows + [rows[0]], [*rows, dict(rows[0], clip="other")]]:
                write(records)
                with self.assertRaises(ValueError):
                    rusty.baseline(path, "live", manifest)
                with self.assertRaises(ValueError):
                    rusty.pin(Path(tmp), ["live"], [path])

    def test_machine_configuration_is_taken_from_the_verified_candidate(self):
        sources = {"a": (None, 640, 480, 60, 120), "b": (None, 640, 480, 25, 120)}
        row = dict(mode="live", clip="a", side="wmedia", execution="wmedia/8/12/10/gop120")
        second = dict(row, clip="b", execution="wmedia/8/12/10/gop50")
        cfg = rusty.execution({0: row, 1: second}, sources)
        self.assertEqual((cfg.workers, cfg.slices, cfg.header), (8, 12, tracks.AUDITED_HEADER))
        self.assertEqual(rusty.execution({0: {}}, sources).execution, "fixed4")
        for other in ("wmedia/4/4/10/gop120", "wmedia/8/12/40/gop120", "wmedia/8/12/10/gop60", "unknown"):
            with self.assertRaises(ValueError):
                rusty.execution({0: row, 1: dict(row, execution=other)}, sources)
        with self.assertRaises(ValueError):
            rusty.execution({0: dict(row, execution="wmedia/8/12/40/gop120")}, sources)

    def test_machine_batch_thread_budget_and_label(self):
        def run(cmd, cwd, n, fps, *, env):
            self.assertEqual(env["RUSTY_THREADS"], "8")
            self.assertEqual(cmd[-1], 240)
            (cwd / "stream.264").write_bytes(b"unit")
            return [100, 1, 10]

        src = Path("test.yuv"), 640, 480, Fraction(60), 2
        with patch.object(tracks, "timed", run), patch.object(rusty.corpus, "digest", return_value="hash"):
            data = rusty.control(Path("control"), src, "recording", "fast", 27, workers=8, expected="hash")
        row = dict(zip(tracks.AUDITED_HEADER, data, strict=True))
        self.assertEqual((row["execution"], row["sha256"]), ("rusty_h264/fast/batch-8/gop240", "hash"))

    def test_timing_order_resume_and_control_hash(self):
        key = ("recording", "sample", 27)
        sources = {"sample": (Path("sample.yuv"), 640, 480, Fraction(60), 120)}
        verified = {key: {"sha256": "a" * 64}}
        candidates = {key: {"sha256": "b" * 64}}
        order = []

        def measure(ours, pair):
            side, fps, data = (("wmedia", 125, candidates) if ours else ("reference", 50, verified))
            order.append(side)
            return [*key, side, pair, 1000, 0, fps, 1, 12, 140, 5, 6, 0, "", "", "", data[key]["sha256"]]

        def accepted(path):
            def run(k, measurements):
                rusty.confirm.write(path, ["mode", "clip", "point", "accepted", "before_cores",
                                           "background_cores", "peak_run_cores"], [[*k, 1, 0.2, 0.1, 0.5]])
                return list(measurements())
            return SimpleNamespace(run=run)

        with (tempfile.TemporaryDirectory() as tmp, patch.object(rusty.confirm, "LoadGuard", accepted),
              patch.object(tracks, "measure", lambda *a, **kw: measure(a[4], a[5])),
              patch.object(rusty, "control", lambda *a, **kw: measure(False, kw["pair"]))):
            folder = Path(tmp)
            args = SimpleNamespace(directory=folder, mode=key[0], candidate="mac-dev3", busy_retries=0,
                                   encoder=Path(__file__), control=Path(__file__), preset="quality")
            rusty.confirm.write(folder / "quality.csv", tracks.HEADER, [measure(True, 0), measure(False, 0)])
            (folder / "curves.csv").write_text("mode,clip,psnr_percent,ssim_percent,vmaf_percent\n"
                                               "recording,sample,n/a,-10,4\n")
            order.clear()
            for _ in range(2):
                rusty.time_pairs(args, sources, candidates, [key], verified)
            self.assertEqual(order, ["reference", "wmedia", "wmedia", "reference", "reference", "wmedia"])
            row, = rusty.report.rows(folder / "pairs.csv")
            self.assertEqual((float(row["relative_percent"]), row["curve_ok"]), (250, "0"))
            verified[key]["sha256"] = "c" * 64
            with self.assertRaisesRegex(ValueError, "cached hash"):
                rusty.time_pairs(args, sources, candidates, [key], verified)
