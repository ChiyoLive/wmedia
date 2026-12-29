from contextlib import redirect_stderr, redirect_stdout
import hashlib
from io import StringIO
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import decode
import records
from record_fixtures import archive, version

CLI = Path(__file__).resolve().parents[2] / "bench.py"
SHA = hashlib.sha256(b"pictures").hexdigest()
ROW = {"stream_id": "a", "needs": "", "output_sha256": SHA, "stream_sha256": "1" * 64, "frames": "4", "codec": "h264"}
OURS = {"fps": 80., "cpu": 9., "memory": 30., "delay": 5, "latency_p95": 20., "latency_p99": 25., "first_frame": 30.}
OTHER = {"fps": 100., "cpu": 6., "memory": 50.}
LIVE = {"live_p50": 17., "live_p95": 33., "live_p99": 50.}


def child(out="pictures", err="frames=4\ndamaged=0\nseconds=0.5\n", code=0):
    """Stands in for the driver."""
    text = f"import sys; sys.stdout.write({out!r}); sys.stderr.write({err!r}); sys.exit({code})"
    return lambda *_, **__: [sys.executable, "-c", text]


def record(date, fps, threads="1", **change):
    base = {"schema": "1", "date": date, "commit": "c" + date, "machine": "cpu", "backend": "software", "version": "v",
            "stream_id": "a", "stream_sha256": "1", "threads": threads, "rounds": "3"} | change
    return [{**base, "decoder": name, "metric": metric, "unit": decode.UNITS[metric], "value": str(value)}
            for name, side in (("wmedia", OURS | {"fps": fps}), ("ffmpeg", OTHER)) for metric, value in side.items()]


class DecodeTests(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(codec="h264", backend="software", threads=[1], rounds=3, damage=None, save=False, machine="cpu")
        machine = patch.object(records.process, "machine", return_value="cpu")
        machine.start()
        self.addCleanup(machine.stop)
        for name, value in (("host", lambda: None), ("alone", lambda cpu, run: run())):
            patcher = patch.object(decode.cpu_load, name, value)
            patcher.start()
            self.addCleanup(patcher.stop)

    def test_problems(self):
        for driver, row, text in (
                (child(), ROW, ""),
                (child(out="other"), ROW, "wrong pictures"),
                (child(code=1, err="Error: bad"), ROW, "failed: Error: bad"),
                (child(err="frames=4\ndamaged=2\n"), ROW, "2 pictures"),
                (child(err="frames=0\ndamaged=0\nunsupported=interlaced pictures\n"), ROW, "rejected: interlaced"),
                (child(err="frames=0\ndamaged=0\nunsupported=x\n"), ROW | {"needs": "interlaced"}, ""),
                (child(out="other"), ROW | {"needs": "interlaced"}, "wrong pictures")):
            with self.subTest(text), patch.object(decode, "wmedia", driver):
                result = decode.problem(self.args, row, 1)
                self.assertTrue(result.startswith(text) and bool(result) == bool(text), result)

    def test_only_a_gpu_may_refuse_a_size(self):
        row = ROW | {"needs": "picture_size"}
        with patch.object(decode, "wmedia", child(err="frames=0\ndamaged=0\nunsupported=x\n")):
            self.assertEqual(decode.problem(self.args, row, 1), "rejected: x")
            for backend in ("d3d12", "mf"):
                self.args.backend = backend
                self.assertEqual(decode.problem(self.args, row, 1), "")

    def test_damage_only_reports_crashes(self):
        for code, text in ((0, ""), (3, "failed")):
            with patch.object(decode, "wmedia", child(code=code)):
                self.assertEqual(decode.survives(self.args, ROW, 1, 7)[:6], text)

    def test_repeated_streams_keep_one_file_header(self):
        header = b"DKIF" + bytes(28)
        with TemporaryDirectory() as tmp:
            for data, more in ((b"\0\0\1packets", b"\0\0\1packets"), (header + b"packets", b"packets")):
                path = Path(tmp) / "source"
                path.write_bytes(data)
                with patch.object(decode, "path_of", return_value=path):
                    row = decode.repeated(self.args, ROW, tmp)
                self.assertEqual(row["path"].read_bytes(), data + more * (decode.REPEAT - 1))
                self.assertEqual(row["frames"], str(4 * decode.REPEAT))

    def test_dual_ivf_repetition_preserves_packets_and_rewrites_timestamps(self):
        self.args.reference = "both"
        header = b"DKIF\0\0\x20\0VP90" + bytes(20)
        packet = (3).to_bytes(4, "little") + bytes(8) + b"abc"
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "stream"
            path.write_bytes(header + packet * 2)
            row = ROW | {"codec": "vp9", "path": path, "frames": "1"}
            result = decode.repeated(self.args, row, tmp)
            data = result["path"].read_bytes()
            self.assertEqual(int.from_bytes(data[24:28], "little"), 2 * decode.REPEAT)
            self.assertEqual(int(result["frames"]), decode.REPEAT)
            for index in range(2 * decode.REPEAT):
                offset = 32 + 15 * index
                self.assertEqual(data[offset + 4:offset + 12], index.to_bytes(8, "little"))
                self.assertEqual(data[offset + 12:offset + 15], b"abc")
            path.write_bytes(header + packet[:-1])
            self.assertRaisesRegex(ValueError, "invalid IVF", decode.repeated, self.args, row, tmp)

    def test_native_must_return_the_locked_samples_before_timing(self):
        self.args.reference, self.args.identity = "both", "libvpx v1@digest"
        row = ROW | {"codec": "vp8", "path": "input"}
        with (patch.object(decode.vpx_reference, "command", child(out="bad")),
              patch.object(decode, "run_wmedia", side_effect=AssertionError)):
            self.assertRaisesRegex(ValueError, "wrong pictures from libvpx", decode.measure,
                                   self.args, version(), row, 1)

    def test_one_thread_uses_no_pool(self):
        args = SimpleNamespace(bin="bin", root=Path(), backend="software")
        with patch.object(decode, "path_of", return_value="a.264"):
            for threads, value in ((1, 0), (4, 4)):
                self.assertEqual(decode.wmedia(args, ROW, "run", threads=threads)[-2:], ["--threads", value])

    def test_speed_alternates_and_takes_the_median(self):
        calls = []

        def run(name, side):
            def measure(*_):
                calls.append(name)
                return side | {"fps": side["fps"] + calls.count(name)}
            return measure
        with TemporaryDirectory() as tmp:
            self.args.results, self.args.save = Path(tmp) / "dec/results.csv", True
            with (patch.object(decode, "DECODERS", {"wmedia": run("wmedia", OURS), "ffmpeg": run("ffmpeg", OTHER)}),
                  patch.object(records, "versions", return_value=version()),
                  patch.object(decode, "check", return_value=True) as check,
                  redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
                decode.speed(self.args, {"a": ROW})
                check.return_value = False
                self.assertRaises(ValueError, decode.speed, self.args, {"a": ROW})
                self.assertRaises(ValueError, decode.speed, self.args, {"a": ROW | {"needs": "interlaced"}})
            rows = decode.RECORDS.read(self.args.results)
        self.assertEqual(calls, ["wmedia", "ffmpeg", "ffmpeg", "wmedia", "wmedia", "ffmpeg"])
        self.assertEqual(len(rows), len(OURS) + len(OTHER))
        self.assertEqual([r["value"] for r in rows if r["metric"] == "fps"], ["82", "102"])
        self.assertIn("| a | software | 1 | 82 / 102 | 80% |", out.getvalue())

    def test_a_longer_run_removes_the_fixed_time(self):
        cpu_to_start = iter((1000, 1000, 9000, 1000, 1000, 1000))

        def run(_, row, __):
            frames = int(row["frames"])
            # Two seconds to start and half a second per picture.
            seconds, cpu = 2 + frames / 2, next(cpu_to_start) + frames * 10
            return OURS | {"fps": frames / seconds, "cpu": cpu / frames, "first_frame": frames}
        with TemporaryDirectory() as tmp:
            source = Path(tmp) / "source"
            source.write_bytes(b"abc")
            row = ROW | {"path": source}
            longer = decode.repeated(self.args, row, tmp)
            self.assertEqual(longer["path"].read_bytes(), b"abc" * decode.REPEAT)
            self.assertEqual(int(longer["frames"]), 4 * decode.REPEAT)
            self.args.threads = [8]
            self.args.results, self.args.save = Path(tmp) / "results.csv", True
            with (patch.object(decode, "DECODERS", {"wmedia": run, "ffmpeg": lambda *_: OTHER}),
                  patch.object(decode, "live", return_value=LIVE),
                  patch.object(records, "versions", return_value=version()),
                  patch.object(decode, "check", return_value=True),
                  redirect_stdout(StringIO()), redirect_stderr(StringIO())):
                decode.speed(self.args, {"a": row})
            values = {r["metric"]: float(r["value"]) for r in decode.RECORDS.read(self.args.results) if r["decoder"] == "wmedia"}
        # One slow start of three changes nothing.
        self.assertEqual([values[k] for k in ("fps", "cpu", "first_frame", "live_p95")], [2, 10, 4, 33])

    def test_live_latency(self):
        text = "frames={}\nlatency_p50_ms=17\nlatency_p95_ms=33\nlatency_p99_ms=50\n"
        with patch.object(decode, "wmedia", child(err=text.format(4))):
            self.assertEqual(decode.live(self.args, ROW, 8), LIVE)
        for driver in (child(err=text.format(3)), child(err=text.format(4), code=1)):
            with patch.object(decode, "wmedia", driver), self.assertRaisesRegex(ValueError, "real time"):
                decode.live(self.args, ROW, 8)
        # Only the points for live playback have it.
        for threads, count in ((1, 0), (4, 0), (8, 1)):
            self.args.threads = [threads]
            with (patch.object(decode, "DECODERS", {"wmedia": lambda *_: OURS, "ffmpeg": lambda *_: OTHER}),
                  patch.object(decode, "repeated", lambda *_: ROW | {"frames": "20"}),
                  patch.object(decode, "live", return_value=LIVE) as live):
                rows = decode.measure(self.args, version("a", "b"), ROW, threads)
            self.assertEqual(live.call_count, count)
            self.assertEqual("17.0 / 33.0 / 50.0" in decode.table(rows), bool(count))

    def test_only_a_gpu_copies_to_memory(self):
        copy = {"download_p50": 1.25, "download_p95": 2.}
        with patch.object(decode, "wmedia", child(err="frames=4\ndownload_p50_ms=1.25\ndownload_p95_ms=2\n")):
            self.assertEqual(decode.download(self.args, ROW, 1), copy)
        for backend, count in (("software", 0), ("d3d12", 1), ("mf", 0)):
            self.args.backend = backend
            with (patch.object(decode, "DECODERS", {"wmedia": lambda *_: OURS, "ffmpeg": lambda *_: OTHER}),
                  patch.object(decode, "repeated", lambda *_: ROW | {"frames": "20"}),
                  patch.object(decode, "live", return_value=LIVE),
                  patch.object(decode, "download", return_value=copy) as download):
                rows = decode.measure(self.args, version("a", "b"), ROW, 1)
            self.assertEqual(download.call_count, count)
            self.assertEqual("| 1.2 / 2.0 |" in decode.table(rows), bool(count))

    def test_records_need_a_commit(self):
        self.args.save = True
        with patch.object(records, "output", lambda *_: " M file"), self.assertRaisesRegex(ValueError, "commit first"):
            decode.speed(self.args, {"a": ROW})

    def test_report_compares_with_the_record_before(self):
        self.args.backend, self.args.threads = None, None
        def report(*records):
            with TemporaryDirectory() as tmp, redirect_stdout(StringIO()) as out:
                self.args.results = Path(tmp) / "results.csv"
                for rows in records:
                    archive(decode.RECORDS, self.args.results, rows)
                return decode.report(self.args, {"a": ROW}), out.getvalue()
        self.assertTrue(report(record("1", 80))[0])
        self.assertTrue(report(record("1", 80), record("2", 77))[0])
        ok, text = report(record("1", 60), record("2", 80), record("3", 70))
        self.assertFalse(ok)
        self.assertIn("a on software with 1 threads fell from 80% at c2 to 70%", text)
        self.assertIn("1 of 1 points have an earlier record. 1 are", text)
        # A record of another backend in between hides nothing.
        ok, text = report(record("1", 80), record("2", 90, backend="d3d12"), record("3", 70))
        self.assertFalse(ok)
        self.assertIn("a on software with 1 threads fell from 80% at c1 to 70%", text)
        # Nor does a later one hide that software became slower.
        ok, text = report(record("1", 80), record("2", 70), record("3", 90, backend="d3d12"))
        self.assertFalse(ok)
        self.assertLess(text.index("## software"), text.index("fell from 80% at c1 to 70%"))
        self.assertLess(text.index("fell from"), text.index("## d3d12"))
        # Other streams, thread counts, backends and machines say nothing about a change.
        for change in ({"stream_sha256": "2"}, {"threads": "8"}, {"machine": "other"}, {"backend": "d3d12"}):
            ok, text = report(record("1", 80, **change), record("2", 60))
            self.assertTrue(ok)
            if "machine" not in change:
                self.assertIn("0 of 1 points have an earlier record", text)

    def test_formats_have_separate_reports(self):
        self.args.backend, self.args.threads = None, None
        for current in (False, True):
            with TemporaryDirectory() as tmp:
                self.args.results = Path(tmp) / "results.csv"
                for name, codec in (("bunny-60", "h264"), ("jellyfish-h265-10m", "h265")):
                    rows = record("1", 80, stream_id=name, backend="d3d12")
                    if current:
                        about = {k: v for k, v in version().items() if k in records.CONTEXT}
                        rows = [row | about | {"schema": records.SCHEMA, "protocol": f"{codec}/decode/x5/60Hz"}
                                for row in rows]
                        decode.RECORDS.append(self.args.results, rows)
                    else:
                        archive(decode.RECORDS, self.args.results, rows)
                for self.args.codec, name, other in (("h264", "bunny-60", "jellyfish-h265-10m"),
                                                     ("h265", "jellyfish-h265-10m", "bunny-60")):
                    with self.subTest(current=current, codec=self.args.codec), redirect_stdout(StringIO()) as out:
                        self.assertTrue(decode.report(self.args, None))
                    self.assertIn(name, out.getvalue())
                    self.assertNotIn(other, out.getvalue())

    def test_formats_without_a_backend(self):
        for codec, options, text in (("h265", [], "choose a --backend"),
                                     ("h265", ["--backend", "software"], "invalid choice"),
                                     ("vp8", ["--backend", "d3d12"], "invalid choice")):
            command = [sys.executable, "-B", CLI, "video", "dec", codec, "check", "--input", "a"]
            done = subprocess.run([*command, *options], capture_output=True, text=True)
            self.assertNotEqual(done.returncode, 0)
            self.assertIn(text, done.stderr)
            self.assertNotIn("Traceback", done.stderr)

    def test_thread_counts(self):
        self.assertEqual(decode.thread_counts("1,4,all,4"), list(dict.fromkeys([1, 4, decode.process.available_cpus()])))
        self.assertRaises(ValueError, decode.thread_counts, "x")


if __name__ == "__main__":
    unittest.main()
