"""The table describes complete inputs. Selection, identities and holdouts precede media access."""
import argparse
import csv
import hashlib
import io
import json
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import zipfile

import files


def row(**options):
    return dict(file_id="sound", group_id="recording", content_id="work", split="dev", tags="marker",
                provider="wpt-media", source_id="speech.wav", format_id="", member="", license="unknown") | options


def locked(data=b"wave"):
    track = files.stream_info(dict(codec_type="audio", codec_name="pcm_s16le", index=0, sample_rate="44100",
                                   channels=1, time_base="1/44100"))
    reference = files.reference(track, 2, "b" * 64)
    return row() | files.counts([track]) | dict(file_sha256=hashlib.sha256(data).hexdigest(),
             file_bytes=str(len(data)), start="0", duration="1/2", index="", container="wav",
             tracks_json=files.compact([track]), reference_json=files.compact({"0": reference}),
             analysis_version=files.VERSION)


def args(*options):
    parser = argparse.ArgumentParser()
    files.filters(parser, prepare=True)
    return parser.parse_args(options)


class Files(unittest.TestCase):
    def setUp(self):
        folder = TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_repository_selection_and_offline_check(self):
        rows = files.pinned()
        self.assertGreater(len(files.select(rows, args("--split", "dev", "--codec", "aac"))), 0)
        self.assertTrue({"bipbop", "bipbop-late"} <= set(files.select(rows, args("--split", "dev", "--media", "both"))))
        self.assertRaises(ValueError, files.select, rows, args("--file", "bipbop", "--media", "audio", "--codec", "h264"))
        for name, record in rows.items():
            self.assertEqual(name, record["file_id"])
            if record["split"] not in files.DEVELOPMENT:
                self.assertRaises(ValueError, files.select, rows, args("--file", name))

    def test_all_filters_are_intersected_and_holdouts_stay_closed(self):
        rows = {k: locked() | {"split": v} for k, v in (("one", "dev"), ("two", "validation"), ("three", "test"))}
        for command in ("", "--file two", "--file three", "--split test", "--file one --file two",
                        "--file one --split regression", "--file one --codec aac", "--file one --file one"):
            with self.subTest(command=command):
                self.assertRaises(ValueError, files.select, rows, args(*command.split()))
        self.assertEqual(list(files.select(rows, args("--split", "dev", "--tag", "marker", "--media", "audio"))), ["one"])
        self.assertEqual(list(files.select(rows, args(), inspect=True)), list(rows))

    def test_malformed_metadata(self):
        r = locked()
        files.validate(r)
        files.validate_lock(r)
        for override in (dict(file_bytes="-1"), dict(file_sha256="bad"), dict(analysis_version="0"),
                         dict(duration="2/4"), dict(media="both"), dict(audio_tracks="2"),
                         dict(tracks_json="{}"), dict(reference_json='{"0":{}}'), dict(reference_json="{}"),
                         dict(tracks_json=r["tracks_json"].replace("44100", "0"))):
            with self.subTest(row=override), self.assertRaises((ValueError, KeyError, ZeroDivisionError)):
                files.validate_lock(r | override)
        for override in (dict(member="../file"), dict(tags="x;x"), dict(source_id="/local.dat"), dict(split="foo")):
            self.assertRaises(ValueError, files.validate, r | override)

    def test_cover_is_not_video_and_unknown_tracks_stay_listed(self):
        cover = files.stream_info(dict(codec_type="video", codec_name="png", index=1, time_base="1/90000",
                                       disposition={"attached_pic": 1}))
        other = files.stream_info(dict(codec_type="subtitle", index=2, time_base="1/10"))
        a = json.loads(locked()["tracks_json"])
        stats = files.counts([*a, cover, other])
        self.assertEqual((stats["media"], stats["video_tracks"], stats["other_tracks"], stats["attachments"]),
                         ("audio", "0", "1", "1"))

    def test_isolation_across_sources_works_and_archives(self):
        file = locked()
        raw = file | dict(source_sha256=file["file_sha256"])
        files.isolation({"a": file}, [raw], [])
        for override in (dict(split="test"), dict(group_id="elsewhere"),
                         dict(content_id="another"), dict(source_sha256="1" * 64)):
            self.assertRaises(ValueError, files.isolation, {"a": file}, [raw | override], [])
        a = row(provider="iso", source_id="compressedMp4.zip", member="one.mp4")
        b = a | dict(group_id="elsewhere", member="two.mp4")
        files.isolation({"a": a, "b": b}, [], [])
        self.assertRaises(ValueError, files.isolation, {"a": a, "b": a}, [], [])
        self.assertRaises(ValueError, files.isolation, {"a": file, "b": file | dict(source_id="b.wav")}, [], [])
        coded = a | dict(members="one.mp4|one.wav", stream_sha256="f" * 64)
        self.assertRaises(ValueError, files.isolation, {"a": a | dict(split="test")}, [], [coded])

    def test_cache_is_shared_and_tampering_fails(self):
        r = locked()
        source = files.corpus.source_path(r, self.root)
        source.parent.mkdir(parents=True)
        source.write_bytes(b"wave")
        with patch.object(files.corpus, "fetch", side_effect=AssertionError):
            target = files.sync(r, self.root)
        self.assertEqual(target.read_bytes(), b"wave")
        target.write_bytes(b"XXXX")
        self.assertRaisesRegex(ValueError, "SHA-256", files.sync, r, self.root)

    def test_zip_uses_only_unambiguous_members_and_validates_before_publishing(self):
        r = locked() | dict(provider="iso", source_id="compressedMp4.zip", member="one.mp4")
        with zipfile.ZipFile(io.BytesIO(), "w") as archive:
            archive.writestr("a/one.mp4", b"wrong")
            with patch.object(files.remote_zip, "archive", return_value=(archive, {})):
                self.assertRaisesRegex(ValueError, "size", files.sync, r, self.root)
                archive.writestr("b/one.mp4", b"wave")
                self.assertRaisesRegex(ValueError, "ambiguous", files.sync, r, self.root)
            self.assertFalse(files.source_path(r, self.root).exists())

    def test_failed_update_does_not_publish(self):
        r = locked()
        dest = self.root / "sample.lock.csv"
        with dest.open("w", newline="") as f:
            w = csv.DictWriter(f, files.LOCK_FIELDS)
            w.writeheader()
            w.writerow(r)
        original = dest.read_bytes()
        rows = {"sound": row()}
        with patch.object(files, "fetch"), patch.object(files, "analyze", return_value=r | dict(duration="-1")):
            self.assertRaises(ValueError, files.update, dest, rows, rows, self.root)
        self.assertEqual(dest.read_bytes(), original)
