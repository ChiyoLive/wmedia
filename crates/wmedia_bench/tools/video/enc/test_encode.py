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

STREAM = encode.Input("bunny-60", "1" * 64, Path("a.h264"))
CLIP = encode.Input("freedoom-long", "2" * 64, Path("b.yuv"), "1920x1080")
SMALL = encode.Input("mini-metro-long", "3" * 64, Path("c.yuv"), "1280x716")
INPUTS = {i.name: i for i in (STREAM, CLIP, SMALL)}
GPUS = encode.BACKENDS[1:]
DRIVER = "frames={0}\nseconds={1}\nfirst_packet_ms=20\nlatency_p50_ms=3\nlatency_p95_ms=5\nlatency_p99_ms=6\n"


def execute(cmd):
    """Stands in for both programs. A tenth of a second to start, then 1000 pictures per second."""
    cmd = list(map(str, cmd))
    frames = int(cmd[cmd.index("-frames:v" if cmd[0] == "ffmpeg" else "--frames") + 1])
    seconds = .1 + frames / (1000 if cmd[0] == "ffmpeg" else 900)
    if cmd[0] == "ffmpeg":
        text = f"frame= {frames} fps=1\nbench: rtime={seconds}s\n"
    else:
        text = DRIVER.format(frames, seconds) + ("" if "software" in cmd else "gpu=Card\ndriver=1.2\n")
    return text, .5 + frames / 1000, 80


class EncodeTests(unittest.TestCase):
    def setUp(self):
        self.args = SimpleNamespace(bin="bin", rounds=2, save=True, machine=None, settings=["live"], input=None,
                                    backend=list(encode.BACKENDS))
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.args.results = Path(self.tmp.name) / "results.csv"
        self.patch(encode, "inputs", lambda args: INPUTS)
        self.patch(records, "output", lambda *c: "" if "status" in c else "a b c")
        self.patch(encode.cpu_load, "alone", lambda cpu, run: run())
        self.patch(encode.cpu_load, "host", lambda: None)

    def patch(self, owner, name, value):
        patcher = patch.object(owner, name, value)
        patcher.start()
        self.addCleanup(patcher.stop)

    def cases(self, **options):
        vars(self.args).update(options)
        return encode.cases(self.args)

    def test_cases(self):
        found = {(c.source.name, c.settings, c.point, c.backends) for c in self.cases(settings=list(encode.SETTINGS))}
        # NVENC has no zero, and takes pictures in CPU memory only through Direct3D 11.
        self.assertEqual({f for f in found if f[3] != ("software",)}, {
            (name, settings, "qp=28", backends) for settings in ("live", "recording")
            for name, backends in ((STREAM.name, GPUS), (CLIP.name, ("nvenc-d3d11",)))})
        self.assertEqual({f[:3] for f in found if f[3] == ("software",)}, {
            (name, settings, point) for name, rate in ((CLIP.name, 8), (SMALL.name, 4))
            for settings, point in (("zero", f"bitrate={rate}000000"), ("live", f"bitrate={rate}000000"),
                                    ("recording", "crf=27"))})
        self.assertRaisesRegex(ValueError, "no input fits", self.cases, backend=["nvenc-d3d12"], input=[CLIP.name])

    def test_commands(self):
        gpu, clip, software = (self.cases(input=[i.name], backend=b, settings=["live"])[0]
                               for i, b in ((STREAM, GPUS), (CLIP, GPUS), (CLIP, ["software"])))
        self.assertNotIn("--size", encode.wmedia(self.args, gpu, "nvenc-d3d11"))
        self.assertIn("--size", encode.wmedia(self.args, clip, "nvenc-d3d11"))
        self.assertIn("-hwaccel", encode.ffmpeg(gpu, 5))
        self.assertNotIn("-hwaccel", encode.ffmpeg(clip, 5))
        self.assertIn("--bitrate 8000000 --threads 8", " ".join(map(str, encode.wmedia(self.args, software, "software"))))
        self.assertIn("-g 120 -b:v 8000000 -maxrate 8000000 -bufsize 8000000",
                      " ".join(map(str, encode.ffmpeg(software, 5))))

    def test_other_settings_show_in_size_or_quality(self):
        def stream(kbps, psnr):
            return {"kbps": kbps, "psnr": psnr}
        self.assertEqual(encode.compare(stream(1005, 40.05), stream(1000, 40)), "")
        for ours in ((1020, 40), (980, 40), (1000, 39.8), (1000, 40.2)):
            self.assertIn("settings differ", encode.compare(stream(*ours), stream(1000, 40)))

    def test_quality(self):
        text = ("frame=  480 fps=9\n[x] PSNR y:41.2 u:40 v:40 average:40.5 min:39 max:inf\n"
                "[x] SSIM Y:0.9 (10.0) U:0.9 (10.0) V:0.9 (10.0) All:0.98 (17.5)\n[x] VMAF score: 93.25\n")
        for log, problem in ((text, None), (text.replace("480", "479"), "479 pictures"), ("", "no pictures"),
                             (text.replace("VMAF", ""), "no vmaf")):
            with patch.object(encode, "execute", return_value=(log, 0, 0)) as run:
                if problem:
                    self.assertRaisesRegex(ValueError, problem, encode.quality, STREAM, "x", 480, encode.QUALITY)
                else:
                    self.assertEqual(encode.quality(STREAM, "x", 480, encode.QUALITY),
                                     {"psnr": 40.5, "ssim": 17.5, "vmaf": 93.25})
                    cmd = run.call_args.args[0]
                    graph = cmd[cmd.index("-filter_complex") + 1]
                    self.assertIn("[0:v]settb=1/60,setpts=N,split=3", graph)
                    self.assertIn("[1:v]trim=end_frame=480,settb=1/60,setpts=N,split=3", graph)

    def test_decoded_pictures_are_our_reconstruction(self):
        sums = Path(self.tmp.name) / "sums"

        def run(cmd):
            Path(str(cmd[-1])).write_text("#tb 0: 1/60\n0, 0, 0, 1, 9, 0x01\n0, 1, 1, 1, 9, 0x02\n")
            return "frame= 2\nPSNR average:40", 0, 0
        with patch.object(encode, "execute", run):
            sums.write_text("0x01\n0x02\n")
            self.assertEqual(encode.quality(CLIP, "x", 2, checksums=sums), {"psnr": 40})
            sums.write_text("0x01\n0x03\n")
            self.assertRaisesRegex(ValueError, "1 pictures to other samples, first 1", encode.quality, CLIP, "x", 2,
                                   checksums=sums)

    def test_check_names_what_is_wrong(self):
        def run(args, case, backend, frames):
            if backend == "nvenc-d3d11":
                raise ValueError("bin failed: no driver")
            # Another bitrate than x264 is no error, another than NVENC of FFmpeg is one.
            return {"kbps": 1000 if backend != "software" else 500, "psnr": 40}
        with patch.object(encode, "encoded", run), redirect_stdout(StringIO()) as out:
            self.assertFalse(encode.check(self.args, self.cases(input=[STREAM.name, SMALL.name])))
        self.assertEqual(out.getvalue(), "bunny-60 for live at qp=28 on nvenc-d3d11 bin failed: no driver\n"
                                         "1 of 3 streams are wrong\n")

    def test_failures_show_the_log(self):
        with self.assertRaisesRegex(ValueError, "failed: broken"):
            encode.execute([sys.executable, "-c", "import sys; sys.exit('broken')"])

    def test_speed_and_report(self):
        stream = Path(self.tmp.name) / "a.h264"
        stream.write_bytes(b"abc")
        with (patch.object(encode, "execute", execute), patch.object(encode, "check", return_value=True) as check,
              patch.dict(INPUTS, {STREAM.name: encode.Input(STREAM.name, STREAM.sha, stream)}),
              redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
            found = self.cases(input=[STREAM.name, CLIP.name])
            self.assertTrue(encode.speed(self.args, found))
            self.assertTrue(encode.report(self.args, found))
            check.return_value = False
            self.assertRaises(ValueError, encode.speed, self.args, found)
        rows, text = encode.RECORDS.read(self.args.results), out.getvalue()
        # On a GPU, the time to start is in neither value.
        self.assertIn("| bunny-60 | live | qp=28 | nvenc-d3d12 | 900 / 1000 | 90% | 1.00 / 1.00 | 80 / 80 "
                      "| 3.0 / 5.0 / 6.0 | 20 |", text)
        self.assertIn("| freedoom-long | live | bitrate=8000000 | software | 823 / 906 | 91% |", text)
        self.assertIn("Card with driver 1.2. Mean", text)
        self.assertIn("0 of 3 points have an earlier record", text)
        self.assertIn("0 of 1 points have an earlier record", text)
        self.assertEqual({(r["encoder"], r["backend"], r["gpu"], r["threads"]) for r in rows},
                         {("ffmpeg", "nvenc-d3d11", "Card", ""), ("wmedia", "nvenc-d3d11", "Card", ""),
                          ("wmedia", "nvenc-d3d12", "Card", ""), ("ffmpeg", "software", "", "8"),
                          ("wmedia", "software", "", "8")})

    def test_quality_replaces_rounded_timestamps(self):
        found = self.cases(input=[SMALL.name])
        old = {"wmedia": "old", "ffmpeg": "9"}
        values = {"kbps": 500, "psnr": 30, "ssim": 14, "vmaf": 86}
        for encoder in old:
            rows = encode.RECORDS.rows(self.args, old, values, gpu="", driver="", encoder=encoder,
                                       backend="software", **found[0].about())
            encode.RECORDS.append(self.args.results, rows)
        self.assertRaisesRegex(ValueError, "quality --save", encode.report, self.args, found)
        self.patch(records, "versions", lambda save: {"wmedia": "new", "ffmpeg": "9"})
        with (patch.object(encode, "encoded", return_value=values) as run,
              patch.object(encode, "bd_rates", return_value={}),
              redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
            self.assertTrue(encode.measure_quality(self.args, found))
            self.assertTrue(encode.report(self.args, found))
        self.assertEqual(run.call_count, 8)
        self.assertNotIn("old", out.getvalue())
        rows = encode.RECORDS.read(self.args.results)
        self.assertEqual(len(rows), 8 + 8 * 4)
        self.assertEqual({r["commit"] for r in encode.quality_rows(rows)}, {"new"})
        self.assertEqual({r["version"] for r in encode.quality_rows(rows)}, {"new+frame-index", "9+frame-index"})

    def test_quality_curves(self):
        bits, asked = {"wmedia": 1000, "x264": 1000}, []

        def run(args, case, backend, frames, metrics):
            asked.append(backend)
            step = encode.CLIP_FRAMES and int(case.point.split("=")[1]) // 1_000_000
            return {"kbps": step * bits["wmedia" if backend else "x264"], "psnr": step, "ssim": step, "vmaf": step}

        def rates(args, pairs):
            # All points of a curve are off by the same factor.
            return {name: 100 * (new[0][0] / old[0][0] - 1) for name, (old, new) in pairs.items()}
        commit = iter(("one", "two", "three"))
        self.patch(records, "versions", lambda save: {"wmedia": next(commit), "ffmpeg": "9"})
        with (patch.object(encode, "encoded", run), patch.object(encode, "bd_rates", rates),
              redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
            found = self.cases(input=[SMALL.name])
            self.assertTrue(encode.measure_quality(self.args, found))
            self.assertEqual(sorted(map(str, asked)), ["None"] * 4 + ["software"] * 4)
            bits["wmedia"] = 1005
            self.assertTrue(encode.measure_quality(self.args, found))
            # The curve of x264 is known by now.
            self.assertEqual(asked[8:], ["software"] * 4)
            bits["wmedia"] = 1020
            self.assertFalse(encode.measure_quality(self.args, found))
            self.assertFalse(encode.report(self.args, found))
            self.assertRaisesRegex(ValueError, "only the software", encode.measure_quality, self.args,
                                   self.cases(input=[STREAM.name]))
        text = out.getvalue()
        self.assertIn("| mini-metro-long | live | +0.0% / +0.0% / +0.0% |  |", text)
        self.assertIn("| mini-metro-long | live | +0.5% / +0.5% / +0.5% | +0.5% / +0.5% / +0.5% |", text)
        self.assertIn("mini-metro-long for live needs +1.5% / +1.5% / +1.5% since two", text)


if __name__ == "__main__":
    unittest.main()
