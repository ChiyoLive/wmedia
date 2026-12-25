from contextlib import redirect_stderr, redirect_stdout
from io import StringIO
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import encode
import records

STREAM = encode.Input("a", "1" * 64, Path("a.h264"))
CLIP = encode.Input("b", "2" * 64, Path("b.yuv"), "1920x1080")
DRIVER = ("gpu=Card\ndriver=1.2\nframes={0}\nseconds={1}\nfirst_packet_ms=20\n"
          "latency_p50_ms=3\nlatency_p95_ms=5\nlatency_p99_ms=6\n")


def execute(cmd):
    """Stands in for both programs. A tenth of a second to start, then 1000 pictures per second."""
    cmd = list(map(str, cmd))
    frames = int(cmd[cmd.index("-frames:v" if cmd[0] == "ffmpeg" else "--frames") + 1])
    seconds = .1 + frames / (1000 if cmd[0] == "ffmpeg" else 900)
    text = f"frame= {frames} fps=1\nbench: rtime={seconds}s\n" if cmd[0] == "ffmpeg" else DRIVER.format(frames, seconds)
    return text, .5 + frames / 1000, 80


class EncodeTests(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(bin="bin", rounds=2, save=True, machine=None, settings=["live"],
                                    backend=list(encode.BACKENDS))

    def test_cpu_pictures_need_direct3d_11(self):
        self.assertEqual(STREAM.backends(encode.BACKENDS), list(encode.BACKENDS))
        self.assertEqual(CLIP.backends(encode.BACKENDS), ["nvenc-d3d11"])
        self.assertEqual(CLIP.backends(["nvenc-d3d12"]), [])
        self.assertIn("--size", encode.wmedia(self.args, CLIP, "nvenc-d3d11", "live"))
        self.assertNotIn("-hwaccel", encode.ffmpeg(CLIP, "live", 5))
        self.assertIn("-hwaccel", encode.ffmpeg(STREAM, "live", 5))

    def test_other_settings_show_in_size_or_quality(self):
        self.assertEqual(encode.compare((1005, 40.05), (1000, 40)), "")
        for ours in ((1020, 40), (980, 40), (1000, 39.8), (1000, 40.2)):
            self.assertIn("settings differ", encode.compare(ours, (1000, 40)))

    def test_quality_needs_all_pictures(self):
        text = "frame=  480 fps=9\n[x] PSNR y:41.2 u:40 v:40 average:40.5 min:39 max:inf\n"
        for log, problem in ((text, None), (text.replace("480", "479"), "479 pictures"), ("", "no pictures")):
            with patch.object(encode, "execute", return_value=(log, 0, 0)):
                if problem:
                    self.assertRaisesRegex(ValueError, problem, encode.quality, STREAM, "x")
                else:
                    self.assertEqual(encode.quality(STREAM, "x"), 40.5)

    def test_check_names_what_is_wrong(self):
        def run(cmd):
            Path(str(cmd[-1])).write_bytes(bytes(1000))
            if "nvenc-d3d11" in cmd:
                raise ValueError("bin failed: no driver")
        with (patch.object(encode, "execute", run), patch.object(encode, "quality", return_value=40.),
              redirect_stdout(StringIO()) as out):
            self.assertFalse(encode.check(self.args, [STREAM]))
        self.assertEqual(out.getvalue(), "a for live on nvenc-d3d11 bin failed: no driver\n1 of 2 streams are wrong\n")

    def test_failures_show_the_log(self):
        with self.assertRaisesRegex(ValueError, "failed: broken"):
            encode.execute([sys.executable, "-c", "import sys; sys.exit('broken')"])

    def test_speed_and_report(self):
        with TemporaryDirectory() as tmp:
            stream = Path(tmp) / "a.h264"
            stream.write_bytes(b"abc")
            self.args.results = Path(tmp) / "results.csv"
            sources = [encode.Input("a", "1" * 64, stream), CLIP]
            with (patch.object(encode, "execute", execute), patch.object(encode, "check", return_value=True) as check,
                  patch.object(records, "output", lambda *c: "" if "status" in c else "a b c"),
                  redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
                self.assertTrue(encode.speed(self.args, sources))
                self.assertTrue(encode.report(self.args, sources))
                self.args.backend = ["nvenc-d3d12"]
                self.assertTrue(encode.report(self.args, sources[:1]))
                check.return_value = False
                self.assertRaises(ValueError, encode.speed, self.args, sources)
            rows = encode.RECORDS.read(self.args.results)
        text = out.getvalue()
        # The time to start is in neither value.
        self.assertIn("| a | live | nvenc-d3d12 | 900 / 1000 | 90% | 1.00 / 1.00 | 80 / 80 | 3.0 / 5.0 / 6.0 | 20 |", text)
        self.assertEqual(text.count("| b | live |"), 2)
        self.assertIn("Card with driver 1.2.", text)
        self.assertIn("0 of 3 points have an earlier record", text)
        self.assertIn("0 of 1 points have an earlier record", text)
        self.assertEqual({(r["encoder"], r["backend"]) for r in rows},
                         {("ffmpeg", "nvenc-d3d11"), ("wmedia", "nvenc-d3d11"), ("wmedia", "nvenc-d3d12")})


if __name__ == "__main__":
    unittest.main()
