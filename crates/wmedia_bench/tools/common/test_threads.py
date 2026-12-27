import os
from pathlib import Path
import shutil
import sys
import tempfile
import unittest
from unittest.mock import Mock, patch

import threads


class ThreadTests(unittest.TestCase):
    def test_macos_waits_for_the_right_name_and_leaves_the_child_unreaped(self):
        timer = object.__new__(threads.MacThreads)
        timer.ids = Mock(return_value=[10, 11])
        timer.sample = Mock(side_effect=[None, None, None, .01, .02, .03, None])
        proc = Mock(pid=123)
        with patch.object(threads.time, "sleep"):
            self.assertEqual(timer.watch(proc, "dec0:0:libopus"), .03)
        timer.sample.assert_called_with(123, 11, b"dec0:0:libopus")
        proc.poll.assert_not_called()
        proc.wait.assert_not_called()

    def test_linux_finds_the_thread_by_name(self):
        with tempfile.TemporaryDirectory() as folder:
            root = Path(folder)
            for thread, name, spent in ((10, "ffmpeg", 5), (11, "enc0:0:libopus", 2_500_000_000)):
                task = root / "10/task" / str(thread)
                task.mkdir(parents=True)
                (task / "comm").write_text(name + "\n")
                (task / "schedstat").write_text(f"{spent} 7 3\n")
            found = list(threads.LinuxThreads(root).read(10, "enc0:0:libopus"))
            self.assertEqual(found, [root / "10/task/11/schedstat"])
            self.assertEqual(list(threads.LinuxThreads(root).read(10, "dec")), [])

    @unittest.skipUnless(shutil.which("ffmpeg") and (os.name == "nt" or sys.platform in ("linux", "darwin")),
                         "requires FFmpeg on Windows, Linux or macOS")
    def test_codec_takes_a_part_of_the_process(self):
        cmd = ["ffmpeg", "-v", "error", "-nostdin", "-f", "lavfi", "-i", "anoisesrc=duration=60:sample_rate=48000",
               "-threads", 1, "-c:a", "libopus", "-f", "null", "-"]
        with tempfile.TemporaryFile() as log:
            codec, cpu, memory = threads.timed(cmd, log, "enc0:0:libopus")
            self.assertGreater(codec, 0.05)
            # The clock of the process has steps of 16 ms for each thread.
            self.assertLess(codec, cpu + 0.1)
            self.assertGreater(memory, 1)
            with self.assertRaisesRegex(ValueError, "no thread dec"):
                threads.timed(cmd, log, "dec")


if __name__ == "__main__":
    unittest.main()
