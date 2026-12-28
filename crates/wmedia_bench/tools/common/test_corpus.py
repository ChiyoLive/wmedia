"""Offline tests for the public dataset manager."""
import array
import csv
import io
import os
import shutil
import subprocess
import sys
import tempfile
import unittest
from contextlib import redirect_stderr, redirect_stdout
from pathlib import Path
from unittest.mock import patch

import corpus
from corpus_manifest import (DEFAULT, FIELDS, LOCK_FIELDS, VIDEO_FIELDS, interval, load, rate, samples,
                             source_url)


class CorpusTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.row = dict(load(DEFAULT)["aom-life"], width="4", height="4",
                        start_time_ms="100", frame_count="45")
        self.youtube = load(DEFAULT)["circus-720"]
        self.sound = dict(self.row, **dict.fromkeys(VIDEO_FIELDS, ""), clip_id="sound", group_id="sound",
                          content_id="sound", media="audio", category="music", provider="xiph-film",
                          source_id="sintel/sintel-master-st.flac", start_time_ms="250", frame_count="24000")

    def manifest(self, *rows, locked=False):
        path = self.root / ("draft.lock.csv" if locked else "draft.csv")
        with path.open("w", newline="") as stream:
            writer = csv.DictWriter(stream, LOCK_FIELDS if locked else FIELDS)
            writer.writeheader()
            writer.writerows(rows)
        return load(path, locked=locked)

    def pick(self, *names):
        """Split the locked corpus into the named clips and the rest."""
        rows = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
        return {k: rows.pop(k) for k in names}, rows

    def test_motion_clips_are_independent_development_material(self):
        extra, main = self.pick("blue-sky", "shields", "crowd-run", "ducks")
        self.assertEqual({r["split"] for r in extra.values()}, {"dev"})
        self.assertEqual(len({r["content_id"] for r in extra.values()}), 3)
        for key in ("clip_id", "content_id", "group_id", "source_id", "source_sha256", "pixel_sha256"):
            self.assertTrue({r[key] for r in extra.values()}.isdisjoint(r[key] for r in main.values()), key)

    def test_camera_check_uses_independent_native_development_clips(self):
        camera, others = self.pick("kristen-sara", "motorcycle", "riverbed", "world-cup")
        for row in camera.values():
            self.assertEqual((row["split"], row["category"], row["provider"]), ("dev", "camera", "aom"))
            self.assertEqual((row["start_time_ms"], row["frame_count"]), ("0", "120"))
            self.assertEqual((row["crop"], row["rotate"], row["scale"], row["sample_fps"]), ("", "0", "none", ""))
            self.assertEqual(rate(row["source_fps"]), rate(row["fps"]))
            for dimension in ("width", "height"):
                self.assertEqual(row[dimension], row["source_" + dimension])
        for key in ("clip_id", "content_id", "group_id", "source_id", "source_sha256", "pixel_sha256"):
            identifiers = {r[key] for r in camera.values()}
            self.assertEqual(len(identifiers), len(camera), key)
            self.assertTrue(identifiers.isdisjoint(r[key] for r in others.values()), key)

    def test_long_gop_windows_are_disjoint_and_stay_in_development(self):
        extra, main = self.pick(*(f"{name}-long" for name in (
            "cdef-dance", "freedoom", "mini-metro", "shaka-apex", "ileheart-milk-crown", "omuomu", "quizknock")))
        self.assertEqual(len({r["content_id"] for r in extra.values()}), 7)
        for row in extra.values():
            self.assertEqual(row["split"], "dev")
            self.assertFalse(row["sample_fps"])
            self.assertEqual(rate(row["source_fps"]), rate(row["fps"]))
            self.assertGreaterEqual(int(row["frame_count"]), 16 * rate(row["fps"]))
            originals = [r for r in main.values() if r["source_sha256"] == row["source_sha256"]]
            self.assertTrue(originals)
            for original in originals:
                for key in ("split", "content_id", "group_id", "source_id", "width", "height", "fps"):
                    self.assertEqual(row[key], original[key])
                self.assertGreaterEqual(interval(row)[0], interval(original)[1])

    def test_each_input_type_has_one_recipe_and_one_lock(self):
        self.assertEqual({p.name for p in DEFAULT.parent.glob("*.csv")},
                         {f"av.{kind}{suffix}.csv" for kind in ("enc", "dec", "file") for suffix in ("", ".lock")})

    def test_public_manifests(self):
        main = load(DEFAULT)
        locked = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
        corpus.check_pair(main, locked)
        self.assertEqual(len(FIELDS), 22)
        self.assertEqual(len(LOCK_FIELDS), 44)
        self.assertEqual({r["provider"] for r in main.values()}, {"xiph", "wikimedia", "aom", "youtube", "xiph-film", "archive", "vcsl"})
        self.assertEqual(source_url(main["camera720"]),
                         "https://media.xiph.org/video/derf/y4m/foreman_cif.y4m")
        self.assertEqual(source_url(main["game1080"]),
                         "https://upload.wikimedia.org/wikipedia/commons/6/66/SuperTux_level_1_all_coins_run.webm")
        self.assertEqual(source_url(self.row),
                         "https://media.xiph.org/video/aomctc/test_set/b1_syn/Life_1080p30_v2.y4m")

    def test_commons_titles_use_one_utf8_path_segment(self):
        row = dict(self.row, provider="wikimedia")
        for title, suffix in [
            ("大切なお知らせ.webm", "f/fc/%E5%A4%A7%E5%88%87%E3%81%AA%E3%81%8A%E7%9F%A5%E3%82%89%E3%81%9B.webm"),
            ("Hi,_I'm_Ruby!_-_RWBY_VT.webm", "9/97/Hi%2C_I%27m_Ruby%21_-_RWBY_VT.webm"),
        ]:
            self.assertEqual(source_url(dict(row, source_id=title)),
                             "https://upload.wikimedia.org/wikipedia/commons/" + suffix)
        for title in ("../clip.webm", "A%2FB.webm", "A?query.webm", "A#frag.webm", "A B.webm"):
            self.assertRaises(ValueError, source_url, dict(row, source_id=title))

    def test_content_group_and_source_cannot_leak(self):
        other = dict(self.row, clip_id="alt", group_id="other-take", split="test",
                     source_id="b1_syn/Life2.y4m")
        with self.assertRaisesRegex(ValueError, "crosses splits"):
            self.manifest(self.row, other)
        self.manifest(self.row, dict(other, split=self.row["split"]))
        with self.assertRaisesRegex(ValueError, "crosses content"):
            self.manifest(self.row, dict(other, group_id=self.row["group_id"], content_id="alt"))
        with self.assertRaisesRegex(ValueError, "source crosses groups"):
            self.manifest(self.row, dict(other, source_id=self.row["source_id"], content_id="alt"))

    def test_exact_time_math(self):
        self.assertEqual(interval(self.youtube), (10830, 10950))
        self.assertEqual(interval(dict(self.row, fps="60000/1001", start_time_ms="1")), (1, 46))
        self.assertEqual(interval(load(DEFAULT)["screen1080"]), (120, 240))

    def test_native_pts_origin_is_first_picture_not_first_selected_picture(self):
        def log(*stamps):
            return "\n".join(["[Parsed_showinfo_1] config in time_base: 1/1000, frame_rate: 30/1",
                              *(f"[Parsed_showinfo_1] pts: {pts} fmt:yuv420p s:4x4 i:P "
                                for pts in stamps)])

        row = dict(self.row, frame_count="2")
        corpus.inspect_frames(row, log(14, 114, 147))
        corpus.inspect_frames(dict(row, start_time_ms="0"), log(14, 47))
        # An earlier missing frame or a gap inside the window must still fail.
        for stamps in ((14, 147, 181), (14, 114, 181)):
            with self.assertRaisesRegex(ValueError, "non-CFR"):
                corpus.inspect_frames(row, log(*stamps))

    def test_report_does_not_need_media(self):
        with patch("corpus.subprocess.run", side_effect=AssertionError("unexpected process")):
            report = self.cli("report", "--provider", "xiph", "--provider", "wikimedia",
                              "--split", "regression", "--content-id", "foreman")
        self.assertIn("camera720", report)
        self.assertIn("camera1080", report)
        self.assertNotIn("game1080", report)
        self.assertIn("content_ids=1", report)
        self.assertIn("fps,frame_count,", report)

    def test_cache_root_precedence(self):
        home = {"HOME": str(self.root), "USERPROFILE": str(self.root)}
        default = self.root / ".cache" / "wmedia" / "corpus"
        for env, flags, expected in [
            (None, [], default),
            ("", [], default),
            ("~/media cache", [], self.root / "media cache"),
            ("~/env", ["--root", "~/override"], self.root / "override"),
        ]:
            with self.subTest(env=env, flags=flags), patch.dict(os.environ, home, clear=True):
                if env is not None:
                    os.environ["WMEDIA_CORPUS_DIR"] = env
                argv = ["corpus.py", "verify", "--clip", "camera720", *flags]
                with patch.object(sys, "argv", argv), patch.object(corpus, "verify") as verify:
                    corpus.main()
                verify.assert_called_once()
                self.assertEqual(verify.call_args.args[1], expected)

    def test_reject_bad_manifest(self):
        for fields in (dict(content_id=""), dict(source_quality="unverified"),
                       dict(width="591"), dict(source_id=".."), dict(clip_id="../x"),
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

    def cli(self, *args, fails=False):
        out = io.StringIO()
        with (patch.object(sys, "argv", ["corpus.py", *args, "--root", str(self.root)]),
              redirect_stdout(out), redirect_stderr(out)):
            if fails:
                with self.assertRaises(SystemExit) as error:
                    corpus.main()
                self.assertEqual(error.exception.code, 2)
            else:
                corpus.main()
        return out.getvalue()

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_lock_update_sync_and_verify(self):
        source = self.sample(4, 4, (bytes([i])*24 for i in range(50)))
        alt = dict(self.row, clip_id="alt", start_time_ms="0", frame_count="1")
        self.manifest(self.row, alt)
        recipe, lock = (str(self.root / name) for name in ("draft.csv", "draft.lock.csv"))
        self.cli("process", recipe)
        before = Path(lock).read_bytes()
        rows = load(Path(lock), locked=True)
        pinned = rows[self.row["clip_id"]]
        self.assertEqual(pinned["luma_mean"], "25.000000")
        self.assertEqual(pinned["source_fps"], "30/1")
        self.assertEqual(rows["alt"]["ti_mean"], "0.000000")
        self.assertIn("2 locked clips", self.cli("check", lock))
        self.assertIn("clips=1", self.cli("report", lock, "--provider", "aom",
                                         "--source-quality", "unknown", "--clip", "alt"))
        self.cli("sync", lock, "--clip", "alt", "--clip", "typo", fails=True)
        self.cli("sync", lock, "--provider", "youtube", fails=True)
        self.cli("verify", lock)
        pixels = corpus.clip_path(pinned, self.root)
        expected = b"".join(bytes([i])*24 for i in range(3, 48))
        self.assertEqual(pixels.read_bytes(), expected)
        pixels.unlink()
        self.cli("sync", lock)
        self.assertEqual(pixels.read_bytes(), expected)
        pixels.write_bytes(bytes(45*24))
        self.cli("verify", lock, fails=True)
        self.cli("sync", lock, fails=True)
        self.assertEqual(before, Path(lock).read_bytes())
        self.cli("process", recipe, "--clip", self.row["clip_id"])
        self.assertEqual(before, Path(lock).read_bytes())
        self.manifest(dict(self.row, frame_count="48"), alt)
        self.cli("process", recipe, fails=True)
        self.cli("process", recipe, "--clip", "alt", fails=True)
        self.cli("verify", lock, "--clip", "alt", fails=True)
        self.assertEqual(before, Path(lock).read_bytes())
        self.manifest(self.row, alt)
        source.write_bytes(b"modified")
        self.cli("sync", lock, fails=True)
        self.cli("verify", lock, fails=True)
        for change in (dict(si_mean="NaN"), dict(edge_density="2"), dict(source_sha256=""),
                       dict(analysis_version="obsolete"), dict(pixel_sha256="123")):
            self.assertRaises(ValueError, self.manifest, dict(pinned, **change), locked=True)
        self.assertRaises(ValueError, self.manifest, pinned, dict(rows["alt"], source_sha256="f"*64),
                          locked=True)
        for key in ("source_sha256", "pixel_sha256"):
            other = dict(rows["alt"], source_id="b1_syn/other.y4m", group_id="other",
                         source_sha256="a"*64, pixel_sha256="b"*64)
            self.assertRaises(ValueError, self.manifest, pinned, dict(other, **{key: pinned[key]}),
                              locked=True)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_metrics_on_known_pixels(self):
        row = dict(self.row, frame_count="4")
        path = self.root / "sample.yuv"
        path.write_bytes(bytes(48) + bytes(16) + bytes([100])*8 + bytes([200])*24)
        metrics = corpus.analyze(row, path)
        self.assertEqual(metrics["duplicate_frame_ratio"], "0.333333")
        self.assertEqual(metrics["luma_mean"], "50.000000")
        self.assertAlmostEqual(float(metrics["luma_stddev"]), 7500**.5, places=5)
        self.assertEqual(metrics["scene_cut_count"], "1")
        for field in ("ti_mean", "ti_p95", "si_mean", "si_p95", "edge_density"):
            self.assertEqual(float(metrics[field]), 0)
        path.write_bytes(bytes(24) + bytes([0, 0, 255, 255])*4 + bytes(8))
        metrics = corpus.analyze(dict(row, frame_count="2"), path)
        self.assertGreater(float(metrics["edge_density"]), 0)
        self.assertGreater(float(metrics["ti_mean"]), 0)

    @unittest.skipUnless(shutil.which("ffmpeg"), "requires FFmpeg")
    def test_native_geometry_and_cadence(self):
        self.sample(4, 4, (bytes([i])*24 for i in range(50)))
        for change in (dict(fps="60"), dict(height="6"), dict(frame_count="48"),
                       dict(crop="2:0:4:4"), dict(pixel_sha256="a"*64)):
            with self.subTest(change=change), self.assertRaises(ValueError):
                corpus.prepare(dict(self.row, **change), self.root)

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
            sha = corpus.prepare(variant, self.root)
            path = corpus.clip_path(dict(variant, pixel_sha256=sha), self.root)
            self.assertEqual(path.read_bytes(), bytes(expected))
        scaled = dict(row, rotate="90", scale="lanczos", width="8", height="16")
        self.assertEqual(len(corpus.prepare(scaled, self.root)), 64)


    def test_media_decides_which_fields_apply(self):
        self.manifest(self.row, self.sound)
        for row in (dict(self.row, media=""), dict(self.row, media="av"), dict(self.row, category="music"),
                    dict(self.row, media="both", sample_fps="30"), dict(self.sound, category="camera"),
                    dict(self.sound, fps="30"), dict(self.sound, media="both"), dict(self.sound, media="video"),
                    dict(self.sound, frame_count="0")):
            with self.subTest(row=row), self.assertRaises(ValueError):
                self.manifest(row)

    def test_sound_windows_count_samples_or_follow_the_pictures(self):
        self.assertEqual(samples(self.sound), (12_000, 36_000))
        self.assertEqual(samples(dict(self.sound, start_time_ms="1", frame_count="1")), (48, 49))
        both = dict(self.row, media="both", fps="30000/1001", start_time_ms="1000", frame_count="30")
        self.assertEqual(interval(both), (30, 60))
        self.assertEqual(samples(both), (48_048, 96_096))

    def test_sound_sources(self):
        for provider, source, url in [
            ("xiph-film", "BBB/BigBuckBunny-stereo.flac", "https://media.xiph.org/BBB/BigBuckBunny-stereo.flac"),
            ("archive", "item/Some folder/02 - Take (1)..flac",
             "https://archive.org/download/item/Some%20folder/02%20-%20Take%20%281%29..flac"),
        ]:
            self.assertEqual(source_url(dict(self.sound, provider=provider, source_id=source)), url)
        vcsl = source_url(dict(self.sound, provider="vcsl", source_id="Zithers/Harpsichord, French/A#0.wav"))
        self.assertRegex(vcsl, r"/VCSL/[0-9a-f]{40}/Zithers/Harpsichord%2C%20French/A%230\.wav$")
        for provider, source in [("archive", "item/../x.flac"), ("archive", "x.flac"), ("archive", "item/x.mp3"),
                                 ("archive", "item/x?y.flac"), ("vcsl", "../x.wav"), ("xiph-film", "other/x.flac")]:
            with self.subTest(source=source), self.assertRaises(ValueError):
                source_url(dict(self.sound, provider=provider, source_id=source))

    def make(self, row, *args):
        """Create a cached source with FFmpeg instead of downloading it."""
        source = corpus.source_path(row, self.root)
        source.parent.mkdir(parents=True)
        subprocess.run(["ffmpeg", "-v", "error", *args, source], check=True)

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_sound_is_locked_verified_and_kept_out_of_video_tests(self):
        self.make(self.sound, "-f", "lavfi", "-i", "sine=1000:r=44100:d=1", "-ac", "1", "-f", "flac")
        self.manifest(self.sound)
        lock = self.root / "draft.lock.csv"
        self.cli("process", str(self.root / "draft.csv"))
        row = load(lock, locked=True)["sound"]
        self.assertEqual((row["source_audio_codec"], row["source_sample_rate"], row["source_channels"]),
                         ("flac", "44100", "1"))
        self.assertEqual((row["pixel_sha256"], row["si_mean"]), ("", ""))
        path = corpus.audio_path(row, self.root)
        pcm = array.array("f", path.read_bytes())
        self.assertEqual(len(pcm), 48_000)
        self.assertEqual(pcm[::2], pcm[1::2])
        crossings = sum(a < 0 <= b for a, b in zip(pcm[::2], pcm[2::2]))
        self.assertAlmostEqual(crossings, 500, delta=1)
        self.assertIn("media audio=1", self.cli("report", str(lock)))
        self.cli("verify", str(lock), "--media", "audio")
        self.cli("verify", str(lock), "--media", "video", fails=True)
        path.unlink()
        self.cli("sync", str(lock))
        path.write_bytes(bytes(24_000 * 8))
        self.cli("verify", str(lock), fails=True)
        for change in (dict(audio_sha256=""), dict(source_channels="6"), dict(luma_mean="1.0"),
                       dict(source_sample_rate="0")):
            with self.subTest(change=change), self.assertRaises(ValueError):
                self.manifest(dict(row, **change), locked=True)
        with self.assertRaisesRegex(ValueError, "truncated"):
            corpus.prepare_audio(dict(self.sound, frame_count="48000"), self.root)

    @unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "requires FFmpeg")
    def test_both_keeps_sound_and_picture_aligned(self):
        """White pictures and a tone both last from 1.0 s to 1.2 s, whichever stream starts first."""
        row = dict(self.row, clip_id="both", media="both", provider="wikimedia", source_id="both.webm",
                   width="64", height="64", start_time_ms="500", frame_count="30", fps="30")
        for name, video, audio in (("sound late", 0, .1), ("picture late", .1, 0)):
            row = dict(row, source_id=name.replace(" ", "_") + ".webm", clip_id=name.replace(" ", "-"))
            picture = "color=black:s=64x64:r=30:d=2,geq=lum='if(between(N,30,35),235,16)':cb=128:cr=128"
            tone = f"aevalsrc='if(between(t,{1 + video - audio},{1.2 + video - audio}),0.5*sin(6283*t),0)':s=48000:d=2"
            with self.subTest(name):
                self.make(row, "-itsoffset", str(video), "-f", "lavfi", "-i", picture, "-itsoffset", str(audio),
                          "-f", "lavfi", "-i", tone, "-map", "0:v", "-map", "1:a", "-c:v", "ffv1",
                          "-pix_fmt", "yuv420p", "-c:a", "flac", "-f", "matroska")
                pinned = corpus.process(row, self.root)
                size = 64 * 64 * 3 // 2
                yuv = corpus.clip_path(pinned, self.root).read_bytes()
                white = [i for i in range(30) if yuv[i * size] > 128]
                pcm = array.array("f", corpus.audio_path(pinned, self.root).read_bytes())[::2]
                loud = [i for i, v in enumerate(pcm) if abs(v) > .1]
                self.assertEqual(len(pcm), 48_000)
                self.assertEqual((white[0], white[-1]), (15, 20))
                # One millisecond is the resolution of Matroska timestamps.
                self.assertAlmostEqual(loud[0] / 48, 500, delta=1.5)
                self.assertAlmostEqual(loud[-1] / 48, 700, delta=1.5)


if __name__ == "__main__":
    unittest.main()
