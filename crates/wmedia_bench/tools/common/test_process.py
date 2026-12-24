from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

import process


class ProcessTests(unittest.TestCase):
    def test_usage_and_output(self):
        with TemporaryDirectory() as tmp, (Path(tmp) / "log").open("w+") as log:
            wall, cpu, memory = process.timed([sys.executable, "-c", "print(42)"], log)
            log.seek(0)
            self.assertEqual(log.read().strip(), "42")
        self.assertGreater(wall, 0)
        self.assertGreaterEqual(cpu, 0)
        self.assertGreater(memory, 0)

    def test_failures_are_errors(self):
        with TemporaryDirectory() as tmp, (Path(tmp) / "log").open("w+") as log:
            with self.assertRaises(subprocess.CalledProcessError):
                process.timed([sys.executable, "-c", "raise SystemExit(3)"], log)

    def test_machine_has_a_name(self):
        self.assertTrue(process.machine())


if __name__ == "__main__":
    unittest.main()
