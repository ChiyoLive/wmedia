import hashlib
from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import shutil
import subprocess
import tarfile
import unittest
from unittest.mock import patch
import wave
import zipfile

import aac
import corpus
import streams
from test_aac import CONFIG, movie

ROW = dict.fromkeys(streams.FIELDS, "") | {
    "stream_id": "a", "set": "conformance", "codec": "h264", "provider": "itu", "source_id": "FRExt/a.zip",
    "license": "unknown", "members": "a.264|a.yuv"}
LOCKED = ROW | {"frames": "1", "stream_sha256": hashlib.sha256(b"stream").hexdigest(),
                "output_sha256": hashlib.sha256(b"pictures").hexdigest(), "mono_sha256": ""}
CLIP = ROW | {"stream_id": "b", "set": "speed", "provider": "jellyfin", "source_id": "b.mkv", "members": "",
              "start_time_ms": "0", "frame_count": "5"}


def download(row, root):
    path = corpus.source_path(row, root)
    path.parent.mkdir(parents=True, exist_ok=True)
    with zipfile.ZipFile(path, "w") as file:
        file.writestr("folder/a.264", b"stream")
        file.writestr("folder\\a.yuv", b"pictures")


class StreamTests(unittest.TestCase):
    def setUp(self):
        temp = TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)

    def test_public_tables_belong_together(self):
        rows = streams.pinned()
        self.assertEqual({row["set"] for row in rows.values()}, set(streams.SETS))
        for row in rows.values():
            if row["set"] == "speed":
                self.assertFalse(row["needs"])
                if row["frame_count"]:
                    samples = 1 if row["codec"] in streams.CODECS else aac.FRAME
                    self.assertEqual(int(row["frames"]), samples * int(row["frame_count"]))

    def test_invalid_rows(self):
        streams.check(ROW)
        streams.check(CLIP)
        for change in ({"set": "other"}, {"codec": "x"}, {"needs": "luck"}, {"stream_id": "a b"}, {"license": ""},
                       {"provider": "other"}, {"source_id": "../a.zip"}, {"members": ""}, {"start_time_ms": "5"},
                       {"start_time_ms": "-1", "frame_count": "5"}, {"start_time_ms": "0", "frame_count": "0"}):
            with self.subTest(change), self.assertRaises(ValueError):
                streams.check(ROW | change)
        with self.assertRaises(ValueError):
            streams.check(CLIP | {"members": "b.264"})

    def test_only_refused_streams_may_lack_an_output(self):
        streams.check_lock(LOCKED)
        blank = {"frames": "", "output_sha256": ""}
        streams.check_lock(LOCKED | blank | {"needs": "interlaced"})
        for change in (blank, {"output_sha256": "zz", "needs": "interlaced"},
                       {"stream_sha256": "", "needs": "interlaced"}, {"frames": "0"},
                       {"mono_sha256": "0" * 64}, {"codec": "opus"}):
            with self.subTest(change), self.assertRaises(ValueError):
                streams.check_lock(LOCKED | change)

    def test_process_writes_a_lock_that_follows_the_recipe(self):
        recipe, lock = self.root / "a.csv", self.root / "a.lock.csv"

        def table(*rows):
            recipe.write_text("\n".join([",".join(streams.FIELDS), *(",".join(r.values()) for r in rows)]) + "\n")
            return streams.load(recipe)

        with patch.object(corpus, "fetch", side_effect=download), patch.object(streams, "count", return_value="1"):
            rows = table(ROW)
            streams.update(lock, rows, rows, self.root)
            self.assertEqual(streams.pinned(recipe), {"a": LOCKED})
            self.assertTrue(streams.stream_path(LOCKED, self.root).exists())
            # A new stream leaves the other rows as they are.
            other = ROW | {"stream_id": "c"}
            rows = table(ROW, other)
            self.assertRaises(ValueError, streams.pinned, recipe)
            streams.update(lock, rows, {"c": other}, self.root)
            self.assertEqual(list(streams.pinned(recipe)), ["a", "c"])
            # A changed row has to be measured again.
            rows = table(ROW | {"license": "CC0-1.0"}, other)
            self.assertRaises(ValueError, streams.pinned, recipe)
            self.assertRaises(ValueError, streams.update, lock, rows, {"c": other}, self.root)
        self.assertEqual({p.name for p in self.root.iterdir()}, {"a.csv", "a.lock.csv", "sources", "streams"})

    def test_sound_keeps_its_right_outputs(self):
        row = ROW | {"codec": "opus", "provider": "opus", "source_id": "vectors.tar.gz", "members": "a.bit|a.dec|am.dec"}
        mono = bytes(36) + b"mono"

        def fetch(row, root):
            path = corpus.source_path(row, root)
            path.parent.mkdir(parents=True, exist_ok=True)
            with tarfile.open(path, "w:gz") as file:
                for name, data in (("a.bit", b"stream"), ("a.dec", bytes(40)), ("am.dec", mono)):
                    info = tarfile.TarInfo("folder/" + name)
                    info.size = len(data)
                    file.addfile(info, BytesIO(data))
        streams.check(row)
        for wrong in ({"members": "a.bit|a.dec"}, {"members": ""}, {"start_time_ms": "0", "frame_count": "5"}):
            self.assertRaises(ValueError, streams.check, row | wrong)
        with patch.object(corpus, "fetch", side_effect=fetch):
            locked = streams.process(row, self.root)
            self.assertEqual(locked["frames"], "10")
            for channels, right in ((2, bytes(40)), (1, mono)):
                output, _ = streams.output_paths(locked, self.root)[channels]
                self.assertEqual(output.read_bytes(), right)
                self.assertEqual(streams.sync(locked, self.root), "ready")
                output.write_bytes(b"other")
                self.assertRaises(ValueError, streams.sync, locked, self.root)
                output.unlink()
                self.assertEqual(streams.sync(locked, self.root), "added")
                self.assertEqual(output.read_bytes(), right)
            # Without inverted phases both are the same.
            mono = bytes(40)
            self.assertEqual(len(streams.output_paths(streams.process(row, self.root), self.root)), 2)
            mono = bytes(44)
            self.assertRaises(ValueError, streams.process, row, self.root)

    def test_aac_has_one_right_output_or_is_a_cut(self):
        units = [bytes([i]) * 5 for i in range(8)]
        sound = BytesIO()
        with wave.open(sound, "wb") as file:
            file.setnchannels(1)
            file.setsampwidth(3)
            file.setframerate(48_000)
            file.writeframes(bytes(range(9)))
        files = {"a.mp4": movie(units, [8]), "a.wav": sound.getvalue()}
        whole = ROW | {"codec": "aac", "provider": "iso", "source_id": "compressedMp4.zip",
                       "members": "a.mp4|a.wav|a.wav"}
        part = CLIP | {"codec": "aac", "provider": "archive", "source_id": "a/b.mp4", "frame_count": "3"}
        for row in (whole, part):
            streams.check(row)
        for wrong in (whole | {"members": "a.mp4"}, whole | {"start_time_ms": "0", "frame_count": "5"},
                      part | {"start_time_ms": "", "frame_count": ""}):
            self.assertRaises(ValueError, streams.check, wrong)

        def extract(url, name, out):
            self.assertIn("referencesWav" if name.endswith("wav") else "compressedMp4", url)
            out.write_bytes(files[name])
        with patch.object(streams.remote_zip, "extract", side_effect=extract) as remote:
            locked = streams.process(whole, self.root)
            streams.check_lock(locked)
            self.assertRaises(ValueError, streams.check_lock, locked | {"output_sha256": ""})
            self.assertEqual(locked["frames"], "3")
            stream = streams.stream_path(locked, self.root)
            self.assertEqual(aac.unpack(stream.read_bytes()), [CONFIG, *units])
            (output, _), = streams.output_paths(locked, self.root).values()
            self.assertEqual(output.read_bytes(), bytes(b for i in range(0, 9, 3) for b in [i, i + 1, i + 2] * 2))
            output.unlink()
            self.assertEqual(streams.sync(locked, self.root), "added")
            self.assertTrue(output.exists())
            # Each file is downloaded once.
            self.assertEqual(remote.call_count, 2)
        source = corpus.source_path(part, self.root)
        source.parent.mkdir(parents=True)
        source.write_bytes(files["a.mp4"])
        locked = streams.process(part | {"start_time_ms": "50"}, self.root)
        streams.check_lock(locked)
        self.assertEqual((locked["frames"], locked["output_sha256"]), ("3072", ""))
        self.assertEqual(streams.output_paths(locked, self.root), {})
        self.assertEqual(aac.unpack(streams.stream_path(locked, self.root).read_bytes()), [CONFIG, *units[2:5]])
        self.assertEqual(streams.sync(locked, self.root), "ready")

    def test_an_md5_confirms_what_ffmpeg_decodes(self):
        file = self.root / "a.md5"
        with patch.object(streams, "decode", return_value=("sha", "0123456789abcdef" * 2)):
            for text in ("0123456789ABCDEF0123456789abcdef *a.yuv\n", "MD5 (a.yuv) = 0123456789abcdef0123456789abcdef"):
                file.write_text(text)
                self.assertEqual(streams.confirmed("stream", "h265", file), "sha")
            file.write_text("f" * 32)
            self.assertRaises(ValueError, streams.confirmed, "stream", "h265", file)

    def test_a_file_gets_the_name_of_its_codec(self):
        file = self.root / "a.ivf"
        file.write_bytes(b"DKIF\0\0 \0I420rest")
        streams.name_codec(file, b"VP80")
        self.assertEqual(file.read_bytes(), b"DKIF\0\0 \0VP80rest")

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_a_list_confirms_each_picture(self):
        row = ROW | {"codec": "vp9", "provider": "libvpx", "source_id": "vp90-2-a.webm", "members": ""}
        for pixel_format, chroma in (("yuv420p", b""), ("gray", b"\x80" * (2 * 32 * 24))):
            source = corpus.source_path(row, self.root)
            source.parent.mkdir(parents=True, exist_ok=True)
            # Pictures without color exist only in AV1.
            codec, encoder = ("vp9", ["libvpx-vp9", "-lossless", "1"]) if not chroma else ("av1", ["libaom-av1"])
            subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=size=64x48:rate=10",
                            "-frames:v", "3", "-c:v", *encoder, "-pix_fmt", pixel_format, "-f", "webm", source], check=True)
            raw = subprocess.run(["ffmpeg", "-v", "error", "-i", source, "-f", "rawvideo", "-"],
                                 check=True, stdout=subprocess.PIPE).stdout
            size = len(raw) // 3
            pictures = [raw[i * size:(i + 1) * size] + chroma for i in range(3)]
            listed = [f"{hashlib.md5(p).hexdigest()}  a-{i}.i420\n" for i, p in enumerate(pictures)]
            other = row | {"codec": codec}
            md5 = corpus.source_path(other | {"source_id": "vp90-2-a.webm.md5"}, self.root)
            md5.parent.mkdir(parents=True, exist_ok=True)
            with self.subTest(pixel_format), patch.object(corpus, "fetch"):
                md5.write_text("".join(listed))
                locked = streams.process(other, self.root)
                self.assertEqual(locked["frames"], "3")
                self.assertEqual(locked["output_sha256"], hashlib.sha256(b"".join(pictures)).hexdigest())
                self.assertEqual(streams.stream_path(locked, self.root).read_bytes()[:4], b"DKIF")
                for wrong in (listed[:2], [*listed[:2], "f" * 32]):
                    md5.write_text("".join(wrong))
                    self.assertRaises(ValueError, streams.process, other, self.root)

    def test_parameter_sets_are_sorted_for_ffmpeg(self):
        def unit(kind, start=b"\0\0\1"):
            return start + bytes([kind << 1, 1, 7])
        stream = self.root / "stream"
        stream.write_bytes(b"\0" + unit(34) + unit(32) + unit(33) + unit(19) + unit(34) + unit(1))
        self.assertEqual(streams.in_order(stream, "h264", self.root), stream)
        expected = b"".join(unit(kind, b"\0\0\0\1") for kind in (32, 33, 34, 19, 34, 1))
        self.assertEqual(streams.in_order(stream, "h265", self.root).read_bytes(), expected)

    def test_sync_prepares_once_and_checks(self):
        with patch.object(corpus, "fetch", side_effect=download) as fetch:
            self.assertEqual(streams.sync(LOCKED, self.root), "added")
            self.assertEqual(streams.sync(LOCKED, self.root), "ready")
            self.assertEqual(fetch.call_count, 1)
            folder = self.root / "streams"
            self.assertEqual([p.read_bytes() for p in folder.iterdir()], [b"stream"])
            with self.assertRaises(ValueError):
                streams.sync(LOCKED | {"stream_sha256": "0" * 64}, self.root)
            self.assertEqual(len(list(folder.iterdir())), 1)

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_cuts_copy_packets_from_a_keyframe(self):
        source = corpus.source_path(CLIP, self.root)
        source.parent.mkdir(parents=True)
        subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=size=64x64:rate=10", "-frames:v", "40",
                        "-c:v", "libx264", "-g", "10", "-keyint_min", "10", "-sc_threshold", "0", "-bf", "0",
                        "-pix_fmt", "yuv420p", "-f", "matroska", source], check=True)
        with patch.object(corpus, "fetch"):
            whole = streams.process(CLIP | {"frame_count": "40"}, self.root)
            first = streams.process(CLIP, self.root)
            later = streams.process(CLIP | {"start_time_ms": "1500"}, self.root)
            self.assertRaises(ValueError, streams.process, CLIP | {"frame_count": "41"}, self.root)
        self.assertEqual((whole["frames"], first["frames"], later["frames"]), ("40", "5", "5"))
        cmd = ["ffmpeg", "-v", "error", "-i", source, "-f", "rawvideo", "-"]
        pictures = subprocess.run(cmd, check=True, stdout=subprocess.PIPE).stdout
        size = 64 * 64 * 3 // 2
        for row, start, end in ((whole, 0, 40), (first, 0, 5), (later, 10, 15)):
            self.assertEqual(row["output_sha256"], hashlib.sha256(pictures[start * size:end * size]).hexdigest())

    def test_selection(self):
        rows = {"a": ROW, "b": CLIP}
        pick = lambda **k: streams.select(rows, SimpleNamespace(**{"stream": None, "set": None, "codec": None} | k))
        self.assertEqual(list(pick(set="speed")), ["b"])
        self.assertEqual(list(pick(stream=["a"])), ["a"])
        for wrong in ({"stream": ["c"]}, {"stream": ["a"], "set": "speed"}):
            self.assertRaises(ValueError, pick, **wrong)


if __name__ == "__main__":
    unittest.main()
