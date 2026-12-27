from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

import demux
import mux
from record_fixtures import version


class DemuxTests(unittest.TestCase):
    def test_only_times_that_the_file_has_are_compared(self):
        reference = {0: [(0.1, 0.0, True), (0.3, 0.05, False)], 1: [(0.0, 0.0, True)]}
        ours, theirs = demux.logged("0,0.1,0,1\n1,0,,1\n0,0.3,0.05,0\n", reference)
        self.assertEqual(mux.difference(theirs, ours, 1e-6), "")
        # FFmpeg makes up decoding times that Matroska lacks.
        ours, theirs = demux.logged("0,0.1,,1\n1,0,,1\n0,0.3,,0\n", reference)
        self.assertEqual(mux.difference(theirs, ours, 1e-6), "")

    def test_wrong_and_missing_packets_are_found(self):
        reference = {0: [(0.1, 0.0, True), (0.3, 0.05, False)], 1: [(0.0, 0.0, True)]}
        for log, text in (("0,0.1,0,1\n1,0,,1\n", "1 video packets instead of 2"),
                          ("0,0.1,0,1\n0,0.3,0.05,0\n", "0 track 1 packets"),
                          ("0,0.1,0,1\n0,0.3,0.05,0\n1,0,,1\n2,0,,1\n", "unexpected tracks [2]"),
                          ("0,0.1,0,1\n0,0.3,0.05,1\n1,0,,1\n", "video packet 1"),
                          ("0,0.1,0,1\n0,0.3,0.05,0\n1,0.2,,1\n", "track 1 packet 0")):
            ours, theirs = demux.logged(log, reference)
            self.assertIn(text, mux.difference(theirs, ours, 1e-6))

    def test_report_compares_reads_but_not_short_times(self):
        def record(commit, **change):
            values = {"fps": 1e5, "memory": 20, "memory_seek": 10}
            values |= {f"{step}{part}": 4 for step in ("open", "seek") for part in ("", "_reads", "_bytes")}
            args = SimpleNamespace(rounds=3)
            about = {"protocol": "p", "container": "mp4", "stream_id": "a", "stream_sha256": "1", "seconds": "600", "tracks": "1"}
            return [row for side, v in (("wmedia", values | change), ("ffmpeg", {"fps": 2e5, "memory": 30}))
                    for row in demux.RECORDS.rows(args, version(commit), v, demuxer=side, **about)]

        def report(*records):
            with TemporaryDirectory() as tmp, redirect_stdout(StringIO()) as out:
                args = SimpleNamespace(results=Path(tmp) / "history.csv", machine=None, container="mp4", seconds=None, tracks=None)
                for rows in records:
                    demux.RECORDS.append(args.results, rows)
                return demux.report(args, None), out.getvalue()
        ok, text = report(record("1"))
        self.assertTrue(ok)
        self.assertIn("| mp4 | a | 10 min | 1 | 4.00 / 4 / 4 | – | 4.00 / 4 / 4 | 10.0 / 5.0 | 10 / 20 / 30 |", text)
        self.assertTrue(report(record("1"), record("2", seek=9, open=9))[0])
        for change, text in (({"seek_reads": 5}, "a in mp4: seek_reads rose from 4 at 1 to 5"),
                             ({"memory_seek": 11}, "memory_seek rose from 10"),
                             ({"scan": 5, "scan_reads": 9, "scan_bytes": 1}, "scan_reads rose from 0"),
                             ({"fps": 8e4}, "12.5 instead of 10.0 us per frame")):
            ok, out = report(record("1"), record("2", **change))
            self.assertFalse(ok)
            self.assertIn(text, out)


if __name__ == "__main__":
    unittest.main()
