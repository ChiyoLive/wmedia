from contextlib import redirect_stdout
from io import StringIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest

import mux
from record_fixtures import archive

LOG = "video,1,0,1\naudio,1024,0\nvideo,2,1,0\naudio,2048,0\naudio,2048,1\n"


class MuxTests(unittest.TestCase):
    def setUp(self):
        self.wanted, self.sound = mux.expected(LOG)

    def found(self, offset=0.0, change=None):
        copy = {track: [(a + offset, b + offset, key) for a, b, key in packets] for track, packets in self.wanted.items()}
        return copy | (change or {})

    def test_log_gives_seconds_and_packets(self):
        self.assertEqual(self.wanted[0], [(1 / 60, 0, True), (2 / 60, 1 / 60, False)])
        self.assertEqual(self.wanted[1][1], (2048 / 48000, 2048 / 48000, True))
        self.assertEqual(self.sound, {0: [1, 2], 1: [2]})

    def test_a_container_may_only_move_everything(self):
        for offset in (0, 0.5):
            self.assertEqual(mux.difference(self.wanted, self.found(offset), 2e-6), "")
        late = self.found(change={1: [(a + 0.001, b + 0.001, key) for a, b, key in self.wanted[1]]})
        self.assertIn("track 1 packet 0", mux.difference(self.wanted, late, 2e-6))
        self.assertEqual(mux.difference(self.wanted, late, mux.TOLERANCE["flv"]), "")
        for change, text in (({1: self.wanted[1][:1]}, "1 track 1 packets instead of 2"),
                             ({2: []}, "0 track 2 packets"), ({3: self.wanted[1]}, "unexpected tracks [3]"),
                             ({0: []}, "0 video packets"),
                             ({0: [(a, b, True) for a, b, _ in self.wanted[0]]}, "video packet 1")):
            self.assertIn(text, mux.difference(self.wanted, self.found(change=change), 1))

    def test_streams_are_split_into_packets(self):
        stream = b"\0\0\0\1\x67set\0\0\0\1\x68set\0\0\1\x65a\0\0\3\0b\0\0\0\1\x41c"
        for container in mux.CONTAINERS:
            self.assertEqual(mux.nal_units(stream, container), [b"\x65a\0\0\3\0b", b"\x41c"])
        delimited = b"\0\0\0\1\x09\xf0\0\0\1\x41c"
        self.assertEqual(mux.nal_units(delimited, "ts"), [b"\x41c"])
        self.assertEqual(mux.nal_units(delimited, "mp4"), [b"\x09\xf0", b"\x41c"])

        def adts(data):
            size = len(data) + 7
            return bytes([0xff, 0xf1, 0x4c, 0x80 | size >> 11, size >> 3 & 255, (size & 7) << 5 | 31, 0xfc]) + data
        packets = [b"a" * 5, b"b" * 3000]
        self.assertEqual(mux.adts_packets(b"".join(map(adts, packets))), packets)
        with self.assertRaisesRegex(ValueError, "broken"):
            mux.adts_packets(adts(b"a") + bytes(9))

    def test_report_compares_with_our_own_record(self):
        def record(commit, **change):
            base = {"schema": "1", "date": commit, "commit": commit, "machine": "cpu", "version": "v", "container": "mp4",
                    "stream_id": "a", "stream_sha256": "1", "seconds": "3600", "rounds": "3"}
            sides = {"wmedia": {"fps": 1e5, "memory": 40, "overhead": 50} | change, "ffmpeg": {"fps": 2e5, "memory": 60}}
            return [base | {"muxer": side, "metric": k, "unit": mux.UNITS[k], "value": str(v)} for side, values in sides.items()
                    for k, v in values.items()]

        def report(*records):
            with TemporaryDirectory() as tmp, redirect_stdout(StringIO()) as out:
                args = SimpleNamespace(results=Path(tmp) / "results.csv", machine="cpu", container="mp4", seconds=None, tracks=None, journal=None)
                for rows in records:
                    archive(mux.RECORDS, args.results, rows)
                return mux.report(args, {"a": {}}), out.getvalue()
        ok, text = report(record("1"))
        self.assertTrue(ok)
        self.assertIn("| mp4 | a | 60 min | 1 | 10.0 / 5.0 | – / 40 / 60 | – | 50 | – | – |", text)
        self.assertTrue(report(record("1"), record("2", fps=9.1e4, memory=41, overhead=50.1))[0])
        for change, text in (({"fps": 8e4}, "a in mp4: 12.5 instead of 10.0 us per frame at 1"),
                             ({"memory": 43}, "a in mp4: memory rose from 40.0 at 1 to 43.0 MiB"),
                             ({"overhead": 51}, "a in mp4: overhead rose from 50.0")):
            ok, out = report(record("1"), record("2", **change))
            self.assertFalse(ok)
            self.assertIn(text, out)


if __name__ == "__main__":
    unittest.main()
