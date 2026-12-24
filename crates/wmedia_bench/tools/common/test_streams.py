import hashlib
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import zipfile

import corpus_manifest
import streams

ROW = {"stream_id": "a", "set": "conformance", "codec": "h264", "container": "annexb", "profile": "Main",
       "width": "16", "height": "16", "fps": "", "pixel_format": "yuv420p", "frames": "1", "needs": "",
       "source": "https://example.com/a.zip", "recipe": "a.264|a.yuv",
       "stream_sha256": hashlib.sha256(b"stream").hexdigest(), "pixel_sha256": hashlib.sha256(b"pictures").hexdigest()}


def download(cmd, **_):
    with zipfile.ZipFile(cmd[cmd.index("--output") + 1], "w") as file:
        file.writestr("folder/a.264", b"stream")
        file.writestr("folder\\a.yuv", b"pictures")


class StreamTests(unittest.TestCase):
    def test_table_is_complete_and_names_known_clips(self):
        rows = streams.load()
        clips = corpus_manifest.load(corpus_manifest.DEFAULT)
        for row in rows.values():
            if row["set"] == "speed":
                self.assertIn(row["source"], clips)
                self.assertFalse(row["needs"])
        self.assertEqual({row["set"] for row in rows.values()}, set(streams.SETS))

    def test_invalid_rows(self):
        for change in ({"set": "other"}, {"codec": "x"}, {"needs": "luck"}, {"width": "0"}, {"stream_sha256": "zz"},
                       {"source": "http://example.com/a.zip"}, {"recipe": ""},
                       {"set": "speed", "fps": "60", "recipe": "x264 -crf 1"},
                       {"set": "speed", "fps": "fast", "recipe": "ffmpeg -crf 1"}):
            with self.subTest(change), self.assertRaises(ValueError):
                streams.check(ROW | change)

    def test_tables_need_hashes(self):
        with TemporaryDirectory() as tmp:
            path = Path(tmp) / "streams.csv"
            for change, ok in (({}, True), ({"stream_sha256": ""}, False), ({"pixel_sha256": ""}, False),
                               ({"pixel_sha256": "", "needs": "interlaced"}, True)):
                streams.write(path, {"a": ROW | change})
                with self.subTest(change):
                    if ok:
                        self.assertEqual(streams.load(path), {"a": ROW | change})
                    else:
                        self.assertRaises(ValueError, streams.load, path)
                        self.assertIn("a", streams.load(path, complete=False))

    def test_sync_downloads_once_and_checks(self):
        with TemporaryDirectory() as tmp, patch.object(streams.subprocess, "run", side_effect=download) as run:
            root = Path(tmp)
            self.assertEqual(streams.sync(ROW, root, None), "added")
            self.assertEqual(streams.sync(ROW, root, None), "ready")
            self.assertEqual(run.call_count, 1)
            self.assertEqual([p.read_bytes() for p in (root / "streams").iterdir()], [b"stream"])
            with self.assertRaises(ValueError):
                streams.sync(ROW | {"stream_sha256": "0" * 64}, root, None)
            self.assertEqual(len(list((root / "streams").iterdir())), 1)

    def test_lock_records_both_hashes(self):
        row = ROW | {"stream_sha256": "", "pixel_sha256": ""}
        with TemporaryDirectory() as tmp, patch.object(streams.subprocess, "run", side_effect=download):
            streams.lock(row, Path(tmp), None)
            self.assertTrue(streams.stream_path(row, Path(tmp)).exists())
        self.assertEqual(row, ROW)

    def test_selection(self):
        rows = {"a": ROW, "b": ROW | {"set": "speed"}}
        pick = lambda **k: streams.select(rows, SimpleNamespace(**{"stream": None, "set": None, "codec": None} | k))
        self.assertEqual(list(pick(set="speed")), ["b"])
        self.assertEqual(list(pick(stream=["a"])), ["a"])
        for wrong in ({"stream": ["c"]}, {"stream": ["a"], "set": "speed"}):
            self.assertRaises(ValueError, pick, **wrong)


if __name__ == "__main__":
    unittest.main()
