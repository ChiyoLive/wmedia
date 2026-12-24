"""A busy sample must invalidate both builds and every pair at the point."""
from contextlib import redirect_stderr
import csv
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import cpu_load


class LoadTests(unittest.TestCase):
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
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "MacCpu") as cpu, \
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
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "MacCpu") as cpu, \
                patch.object(cpu_load.time, "sleep"):
            guard = cpu_load.LoadGuard(Path(tmp) / "load.csv")
            cpu.return_value.background.return_value = 0.0

            def fail():
                raise ValueError("VBV exceeded")

            with self.assertRaisesRegex(ValueError, "VBV exceeded"):
                guard.run(("live", "game720", 8000000), fail)

    def test_preflight_timeout_and_repeated_group_load_fail_closed(self):
        with TemporaryDirectory() as tmp, patch.object(cpu_load, "MacCpu") as cpu, \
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
