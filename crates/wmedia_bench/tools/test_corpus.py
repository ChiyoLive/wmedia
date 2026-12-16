"""Offline tests for the dataset manager."""
import csv
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import corpus


class CorpusTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.row = dict(corpus.load(corpus.DEFAULT)["circus-720"], i420_sha256="")

    def manifest(self, *rows):
        path = self.root / "draft.csv"
        with path.open("w", newline="") as f:
            writer = csv.DictWriter(f, corpus.FIELDS)
            writer.writeheader()
            writer.writerows(rows)
        return corpus.load(path)

    def test_group_and_source_cannot_leak(self):
        other = dict(self.row, clip_id="alt", split="test", width="1920", height="1080")
        with self.assertRaisesRegex(ValueError, "crosses splits"):
            self.manifest(self.row, other)
        with self.assertRaisesRegex(ValueError, "crosses groups"):
            self.manifest(self.row, dict(other, group_id="renamed"))
        with self.assertRaisesRegex(ValueError, "identical pixels"):
            self.manifest(dict(self.row, i420_sha256="a"*64),
                          dict(other, group_id="other", source_id="abcdefghijk", i420_sha256="a"*64))

    def test_exact_time_math(self):
        self.assertEqual(corpus.interval(self.row), (10830, 10950))
        self.assertEqual(corpus.interval(dict(self.row, fps="60000/1001",
                                              start_time_ms="1", end_time_ms="2000")), (1, 120))

    def test_reject_bad_manifest(self):
        for fields in (dict(width="591"), dict(source_id=".."), dict(clip_id="../x"),
                       dict(fps="0/1"), dict(format_id="best"), dict(end_time_ms="100")):
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                self.manifest(dict(self.row, **fields))
        with self.assertRaises(ValueError):
            self.manifest(self.row, self.row)

    def test_fetch_one_pinned_format(self):
        with self.assertRaises(ValueError):
            corpus.fetch(self.row, self.root, None)

        def download(args, *, check, cwd):
            self.assertIn("--ignore-config", args)
            self.assertIn("--no-playlist", args)
            self.assertEqual(args[args.index("-f") + 1], "123")
            self.assertTrue(args[-1].endswith(self.row["source_id"]))
            (Path(cwd) / "source").write_bytes(b"sample")

        with patch("corpus.subprocess.run", side_effect=download):
            corpus.fetch(self.row, self.root, "123")
            with self.assertRaises(ValueError):
                corpus.fetch(self.row, self.root, "123")

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_y4m_freeze_and_verify(self):
        row = dict(self.row, width="4", height="4", start_time_ms="100", end_time_ms="1600")
        source = self.root / "sample.y4m"
        source.write_bytes(b"YUV4MPEG2 W4 H4 F30:1 Ip A1:1 C420jpeg\n" + b"".join(
            b"FRAME\n" + bytes([i])*24 for i in range(50)))
        for change in (dict(fps="60"), dict(height="6"), dict(end_time_ms="2000")):
            with self.assertRaises(ValueError):
                corpus.prepare(dict(row, **change), self.root, source)
        corpus.prepare(row, self.root, source)
        with self.assertRaisesRegex(ValueError, "freeze"):
            corpus.verify(row, self.root)
        name = row["clip_id"]
        frozen = self.root / "v1.csv"
        corpus.freeze(self.manifest(row), self.root, frozen)
        pinned = corpus.load(frozen)[name]
        corpus.verify(pinned, self.root)
        with self.assertRaises(FileExistsError):
            corpus.freeze(self.manifest(row), self.root, frozen)
        with self.assertRaises(ValueError):
            corpus.verify(dict(pinned, split="test"), self.root)
        pixels = self.root / "clips" / name / f"{name}.yuv"
        self.assertEqual(pixels.read_bytes(), b"".join(bytes([i])*24 for i in range(3, 48)))
        pixels.write_bytes(bytes(45*24))
        with self.assertRaisesRegex(ValueError, "digest"):
            corpus.verify(pinned, self.root)


if __name__ == "__main__":
    unittest.main()
