"""A busy sample must invalidate both builds and every pair at the point."""
from contextlib import redirect_stderr
import csv
from io import StringIO
from pathlib import Path
import sys
import time
from tempfile import TemporaryDirectory, TemporaryFile
import unittest
from unittest.mock import Mock, patch

import cpu_load
import process


class LoadTests(unittest.TestCase):
    def test_other_programs_are_what_is_left(self):
        cpu = object.__new__(cpu_load.WindowsCpu)
        self.assertEqual(cpu.background((1, 10, 2), (3, 20, 9)), 1.5)
        self.assertEqual(cpu.background((1, 10, 2), (3, 20, 13)), 0)

    def test_linux_counts_steal_once_and_respects_affinity(self):
        cpu = object.__new__(cpu_load.LinuxCpu)
        cpu.cpus, cpu.ticks = {0, 2}, 100
        lines = ["cpu  500 20 0 10 60 0 0 0", "cpu0 100 4 20 800 4 6 7 8 30 1",
                 "cpu1 999 0 0 7 1 8 9 11 0 0", "cpu2 5 0 0 90 1000 0 0 0 0 0", "intr 0"]
        self.assertEqual(cpu.busy(lines), 1.5)
        self.assertRaisesRegex(RuntimeError, "missing CPU", cpu.busy, lines[:3])
        self.assertEqual(cpu.background((0, 1, 0), (2, 4, 2)), .5)

    @unittest.skipUnless(sys.platform in ("darwin", "win32", "linux"), "reads the processor")
    def test_our_own_work_does_not_count(self):
        cpu = cpu_load.host()
        start = cpu.read()
        used = time.process_time()
        while time.process_time() < used + .2:
            pass
        with TemporaryFile() as log:
            _, child, _ = process.timed([sys.executable, "-c", ""], log)
        end = cpu.read()
        self.assertGreaterEqual(end[2] - start[2], .19 + child)
        self.assertLess(cpu.background(start, end), cpu.cores)

    def test_disturbed_runs_are_repeated(self):
        results = iter(range(20))
        with patch.object(cpu_load.time, "sleep") as sleep, redirect_stderr(StringIO()) as err:
            cpu = Mock(cores=8)
            # Busy, quiet, disturbed run, quiet, good run.
            cpu.background.side_effect = [3, .1, 2, .1, .5]
            self.assertEqual(cpu_load.alone(cpu, lambda: next(results)), 1)
            self.assertEqual(sleep.call_count, 3)
            self.assertIn("used 2.0 cores", err.getvalue())
            cpu.cores = 16
            cpu.background.side_effect = [1.5, 2]
            self.assertEqual(cpu_load.alone(cpu, lambda: next(results)), 2)
            cpu.cores = 8
            cpu.background.side_effect = [.1, 2] * 10
            self.assertRaises(cpu_load.BusyHost, cpu_load.alone, cpu, lambda: next(results))
            cpu.background.side_effect = None
            cpu.background.return_value = 3
            self.assertRaises(cpu_load.BusyHost, cpu_load.alone, cpu, self.fail)

    def test_mac_retry_waits_before_a_full_rolling_second(self):
        cpu = Mock(spec=cpu_load.MacCpu)
        cpu.read.side_effect = range(12)
        cpu.background.side_effect = [.9, .8]
        with patch.object(cpu_load.time, "sleep") as sleep:
            cpu_load.idle(cpu, .8, True)
        self.assertEqual([call.args for call in sleep.call_args_list], [(10,)] + [(.1,)] * 11)
        self.assertEqual([call.args for call in cpu.background.call_args_list], [(0, 10), (1, 11)])

    def test_tick_wrap_and_process_cpu_subtraction(self):
        cpu = object.__new__(cpu_load.MacCpu)
        cpu.cores = 8
        start = (1, (2**32 - 1, 0, 0, 0) + (0, 0, 0, 0) * 7, 5)
        end = (2, (99, 0, 0, 0) + (100, 0, 0, 0) * 2 +
               (0, 100, 0, 0) + (0, 0, 100, 0) * 4, 8.5)
        self.assertEqual(cpu.background(start, end), 0.5)
        with self.assertRaises(RuntimeError):
            cpu.background(start, start)

    def test_wait_then_discard_all_six_for_a_single_spike(self):
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "host") as cpu, \
                patch.object(cpu_load.time, "sleep") as sleep, redirect_stderr(StringIO()):
            path = Path(tmp) / "load.csv"
            guard = cpu_load.LoadGuard(path)
            cpu.return_value.background.side_effect = [
                1.1, 0.7, 1.6, *([0.5] * 5), 0.7,
                0.6, *([0.9] * 6), 0.9,
            ]
            indices = iter(range(12))
            rows = guard.run(("live", "game720", 8000000),
                             lambda: (next(indices) for _ in range(6)))
            self.assertEqual(rows, list(range(6, 12)))
            self.assertEqual(sleep.call_count, 3)
            with path.open() as log:
                self.assertEqual([r["accepted"] for r in csv.DictReader(log)], ["0", "1"])

    def test_never_retry_an_encoder_failure(self):
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "host") as cpu, \
                patch.object(cpu_load.time, "sleep"):
            guard = cpu_load.LoadGuard(Path(tmp) / "load.csv")
            cpu.return_value.background.return_value = 0.0

            def fail():
                raise ValueError("VBV exceeded")

            with self.assertRaisesRegex(ValueError, "VBV exceeded"):
                guard.run(("live", "game720", 8000000), fail)

    def test_preflight_timeout_and_repeated_group_load_fail_closed(self):
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "host") as cpu, \
                patch.object(cpu_load.time, "sleep"), redirect_stderr(StringIO()):
            path = Path(tmp) / "load.csv"
            guard = cpu_load.LoadGuard(path)
            cpu.return_value.background.return_value = 0.9
            with self.assertRaisesRegex(RuntimeError, "host busy"):
                guard.run(("live", "game720", 8000000), lambda: self.fail("ran while busy"))
            cpu.return_value.background.side_effect = [0.5, *([1.1] * 6), 1.1] * 5
            with self.assertRaisesRegex(RuntimeError, "five busy"):
                guard.run(("live", "game720", 8000000), lambda: range(6))
            with path.open() as log:
                self.assertEqual([r["accepted"] for r in csv.DictReader(log)], ["0"] * 5)
