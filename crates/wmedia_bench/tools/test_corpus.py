"""Offline tests for the public dataset manager."""
import csv
from pathlib import Path
import shutil
import tempfile
import unittest
from unittest.mock import patch

import corpus
from corpus_manifest import DEFAULT, FIELDS, interval, load, source_url


class CorpusTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.row = dict(load(DEFAULT)["aom-life"], width="4", height="4",
                        start_time_ms="100", frame_count="45")
        self.youtube = load(DEFAULT.with_name("youtube.csv"))["circus-720"]

    def manifest(self, *rows):
        path = self.root / "draft.csv"
        with path.open("w", newline="") as stream:
            writer = csv.DictWriter(stream, FIELDS)
            writer.writeheader()
            writer.writerows(rows)
        return load(path)

    def test_public_manifests(self):
        main = load(DEFAULT)
        extras = load(DEFAULT.with_name("youtube.csv"))
        self.manifest(*main.values(), *extras.values())
        self.assertEqual({r["provider"] for r in main.values()}, {"xiph", "wikimedia", "aom"})
        self.assertEqual(source_url(main["camera720"]),
                         "https://media.xiph.org/video/derf/y4m/foreman_cif.y4m")
        self.assertEqual(source_url(main["game1080"]),
                         "https://upload.wikimedia.org/wikipedia/commons/6/66/SuperTux_level_1_all_coins_run.webm")
        self.assertEqual(source_url(self.row),
                         "https://media.xiph.org/video/aomctc/test_set/b1_syn/Life_1080p30_v2.y4m")

    def test_group_and_source_cannot_leak(self):
        other = dict(self.row, clip_id="alt", split="test", rotate="180")
        with self.assertRaisesRegex(ValueError, "crosses splits"):
            self.manifest(self.row, other)
        with self.assertRaisesRegex(ValueError, "cross groups"):
            self.manifest(self.row, dict(other, group_id="renamed"))
        for field in ("source_sha256", "pixel_sha256"):
            self.assertRaises(ValueError, self.manifest, dict(self.row, **{field: "a"*64}),
                              dict(self.youtube, **{field: "a"*64}))
        self.assertRaises(ValueError, self.manifest, dict(self.row, source_sha256="a"*64),
                          dict(other, split=self.row["split"], source_sha256="b"*64))

    def test_exact_time_math(self):
        self.assertEqual(interval(self.youtube), (10830, 10950))
        self.assertEqual(interval(dict(self.row, fps="60000/1001", start_time_ms="1")), (1, 46))
        self.assertEqual(interval(load(DEFAULT)["screen1080"]), (120, 240))

    def test_reject_bad_manifest(self):
        for fields in (dict(width="591"), dict(source_id=".."), dict(clip_id="../x"),
                       dict(provider="local"), dict(provider="i420"), dict(provider="generated"),
                       dict(provider="youtube", format_id="123"), dict(provider="xiph"),
                       dict(provider="wikimedia"), dict(source_id="https://example.org/a.y4m"),
                       dict(fps="0/1"), dict(format_id="1"), dict(frame_count="0"),
                       dict(start_time_ms="-1"), dict(crop="1:0:4:4"), dict(crop="0:0:0:4"),
                       dict(crop="0:0:4:2"), dict(rotate="91"), dict(scale="none,hflip"),
                       dict(tags="text;text"), dict(tags="a;b,c"), dict(license=""),
                       dict(sample_fps="30,scale=2:2"), dict(pixel_format="nv12")):
            with self.subTest(fields=fields), self.assertRaises(ValueError):
                self.manifest(dict(self.row, **fields))
        for fmt in ("", "best", "137+140"):
            self.assertRaises(ValueError, self.manifest, dict(self.youtube, format_id=fmt))
        self.assertRaises(ValueError, self.manifest, self.row, self.row)

    def test_rendition_cache(self):
        def download(args, *, check, cwd):
            self.assertIn("--ignore-config", args)
            self.assertIn("--no-playlist", args)
            self.assertEqual(args[args.index("-f") + 1], self.youtube["format_id"])
            self.assertTrue(args[-1].endswith(self.youtube["source_id"]))
            (Path(cwd) / "source").write_bytes(b"sample")

        with patch("corpus.subprocess.run", side_effect=download) as run:
            corpus.fetch(self.youtube, self.root)
            corpus.fetch(dict(self.youtube, clip_id="alt", rotate="90"), self.root)
            run.assert_called_once()
            self.assertRaises(ValueError, corpus.fetch,
                              dict(self.youtube, source_sha256="f"*64), self.root)
        self.assertNotEqual(corpus.source_path(self.youtube, self.root),
                            corpus.source_path(dict(self.youtube, format_id="137"), self.root))

    def sample(self, width, height, frames):
        source = corpus.source_path(self.row, self.root)
        source.parent.mkdir(parents=True)
        source.write_bytes(f"YUV4MPEG2 W{width} H{height} F30:1 Ip A1:1 C420jpeg\n".encode() +
                           b"".join(b"FRAME\n" + frame for frame in frames))
        return source

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_y4m_freeze_and_verify(self):
        row = self.row
        self.sample(4, 4, (bytes([i])*24 for i in range(50)))
        for change in (dict(fps="60"), dict(height="6"), dict(frame_count="48"),
                       dict(crop="2:0:4:4"), dict(source_sha256="a"*64)):
            with self.subTest(change=change), self.assertRaises(ValueError):
                corpus.prepare(dict(row, **change), self.root)
        corpus.prepare(row, self.root)
        self.assertRaises(ValueError, corpus.verify, row, self.root)
        name = row["clip_id"]
        frozen = self.root / "v1.csv"
        corpus.freeze(self.manifest(row), self.root, frozen)
        pinned = load(frozen)[name]
        self.assertTrue(corpus.frozen(pinned))
        corpus.verify(pinned, self.root)
        self.assertRaises(FileExistsError, corpus.freeze, self.manifest(row), self.root, frozen)
        for change in (dict(split="test"), dict(rotate="90"), dict(start_time_ms="101")):
            self.assertRaises(ValueError, corpus.verify, dict(pinned, **change), self.root)
        pixels = self.root / "clips" / name / f"{name}.yuv"
        self.assertEqual(pixels.read_bytes(), b"".join(bytes([i])*24 for i in range(3, 48)))
        pixels.write_bytes(bytes(45*24))
        self.assertRaises(ValueError, corpus.verify, pinned, self.root)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_crop_then_clockwise_rotation_then_scale(self):
        self.sample(8, 6, [bytes(range(72))])
        row = dict(self.row, crop="2:0:4:2", start_time_ms="0", frame_count="1")
        for angle, expected in [
            ("0", [2, 3, 4, 5, 10, 11, 12, 13, 49, 50, 61, 62]),
            ("90", [10, 2, 11, 3, 12, 4, 13, 5, 49, 50, 61, 62]),
            ("180", [13, 12, 11, 10, 5, 4, 3, 2, 50, 49, 62, 61]),
            ("270", [5, 13, 4, 12, 3, 11, 2, 10, 50, 49, 62, 61]),
        ]:
            w, h = ("2", "4") if angle in ("90", "270") else ("4", "2")
            variant = dict(row, rotate=angle, width=w, height=h, clip_id=angle)
            corpus.prepare(variant, self.root)
            path = self.root / "clips" / angle / f"{angle}.yuv"
            self.assertEqual(path.read_bytes(), bytes(expected))
        scaled = dict(row, rotate="90", scale="lanczos", width="8", height="16")
        corpus.prepare(scaled, self.root)
        self.assertTrue(corpus.frozen(corpus.locked_row(scaled, self.root)))


if __name__ == "__main__":
    unittest.main()
