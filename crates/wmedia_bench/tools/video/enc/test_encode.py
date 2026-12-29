from contextlib import redirect_stderr, redirect_stdout
from fractions import Fraction
from io import StringIO
from pathlib import Path
import sys
from tempfile import TemporaryDirectory
from types import SimpleNamespace
import unittest
from unittest.mock import patch

import encode
import records
from record_fixtures import version

STREAM = encode.Input("bunny-60", "1" * 64, Path("a.h264"), 480, Fraction(60))
CLIP = encode.Input("freedoom-long", "2" * 64, Path("b.yuv"), 960, Fraction(60), "1920x1080")
SMALL = encode.Input("mini-metro-long", "3" * 64, Path("c.yuv"), 960, Fraction(60), "1280x716")
INPUTS = {i.name: i for i in (STREAM, CLIP, SMALL)}
GPUS = encode.BACKENDS[1:3]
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
                                    backend=["software", *GPUS], action="speed", threads="8", slices=None,
                                    ffmpeg_encoder="ffmpeg", vmaf_step=5, split=None, set=None)
        self.tmp = TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.args.results = Path(self.tmp.name) / "results.csv"
        self.patch(encode, "inputs", lambda args: INPUTS)
        self.patch(records, "versions", lambda _: version())
        self.patch(records.process, "machine", lambda: "cpu")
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
            for name, backends in ((STREAM.name, GPUS), (CLIP.name, ("nvenc-d3d11",)), (SMALL.name, ("nvenc-d3d11",)))})
        self.assertEqual({f[:3] for f in found if f[3] == ("software",)}, {
            (name, settings, point) for name, rate in ((CLIP.name, 8), (SMALL.name, 4))
            for settings, point in (("zero", f"bitrate={rate}000000"), ("live", f"bitrate={rate}000000"),
                                    ("recording", "crf=27"))})
        self.assertRaisesRegex(ValueError, "no input fits", self.cases, backend=["nvenc-d3d12"], input=[CLIP.name])

    def test_the_encoders_of_windows(self):
        self.patch(encode, "inputs", lambda args: {i.name: i for i in (CLIP, SMALL)})
        found = self.cases(backend=list(encode.MF), settings=list(encode.SETTINGS))
        # Each is compared with itself, and none takes encoded streams.
        self.assertEqual({(c.source.name, c.settings, c.point, c.backends) for c in found}, {
            (name, settings, encode.MF_POINT, (backend,)) for name in (CLIP.name, SMALL.name)
            for settings in ("live", "recording") for backend in encode.MF})
        for case in found:
            ours, theirs = (" ".join(map(str, c)) for c in (encode.wmedia(self.args, case, case.backends[0]),
                                                             encode.ffmpeg(case, 5)))
            self.assertIn("--quality 70", ours)
            self.assertIn(f"h264_mf -hw_encoding {int(case.backends == ('mf-hardware',))}", theirs)
        def run(args, case, backend, frames):
            return {"kbps": 900 if backend else 1000, "psnr": 40}
        with patch.object(encode, "encoded", run), redirect_stdout(StringIO()) as out:
            self.assertFalse(encode.check(self.args, self.cases(backend=list(encode.MF), settings=["live"], input=[CLIP.name])))
        # Only the encoder on the processor has settings that FFmpeg cannot reach.
        self.assertIn("on mf-hardware has -10.0% bytes", out.getvalue())
        self.assertIn("1 of 2 streams are wrong", out.getvalue())

    def test_the_encoders_of_windows_have_a_report_of_their_own(self):
        with (patch.object(encode, "execute", execute), patch.object(encode, "check", return_value=True),
              redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
            encode.speed(self.args, self.cases(backend=list(encode.MF), input=[CLIP.name]))
            self.args.backend = list(encode.BACKENDS)
            self.args.threads = None
            self.assertTrue(encode.report(self.args))
        self.assertIn("## Speed of the encoders of Windows", out.getvalue())
        self.assertNotIn("NVENC", out.getvalue())
        self.assertEqual({(r["encoder"], r["backend"]) for r in encode.RECORDS.read(self.args.results)},
                         {(e, b) for e in ("wmedia", "ffmpeg") for b in encode.MF})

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

    def test_native_cadence_frames_and_independent_slices(self):
        source = encode.replace(SMALL, fps=Fraction(30_000, 1001), frames=123)
        with patch.dict(INPUTS, {SMALL.name: source}):
            case, = self.cases(input=[SMALL.name], backend=["software"], threads="20", slices=6)
        ours = " ".join(map(str, encode.wmedia(self.args, case, "software")))
        theirs = " ".join(map(str, encode.ffmpeg(case, case.source.frames)))
        self.assertIn("--threads 20 --slices 6 --fps 30000/1001", ours)
        self.assertIn("-r 30000/1001", theirs)
        self.assertIn("-frames:v 123", theirs)
        self.assertIn("-g 59", theirs)
        self.assertNotIn("-stream_loop", theirs)
        self.assertIn("/123frames/high/g59/slices=6", case.protocol(self.args))
        with self.assertRaisesRegex(ValueError, "only the longer trial"):
            encode.ffmpeg(case, 124)
        with self.assertRaisesRegex(ValueError, "only the longer trial"):
            encode.run_wmedia(self.args, case, "software", 124, {})
        gpu = encode.replace(case, backends=("nvenc-d3d11",), settings="live", point=encode.QP)
        self.assertIn("-stream_loop", encode.ffmpeg(gpu, source.frames * encode.REPEAT))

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
            with patch.object(encode, "execute", return_value=(log, 0, 0)):
                if problem:
                    self.assertRaisesRegex(ValueError, problem, encode.quality, STREAM, "x", 480, encode.QUALITY)
                else:
                    self.assertEqual(encode.quality(STREAM, "x", 480, encode.QUALITY),
                                     {"psnr": 40.5, "ssim": 17.5, "vmaf": 93.25})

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
        self.args.backend = ["software", "nvenc-d3d12", "nvenc-d3d11"]
        with patch.object(encode, "encoded", run), redirect_stdout(StringIO()) as out:
            self.assertFalse(encode.check(self.args, self.cases(input=[STREAM.name, SMALL.name])))
        self.assertEqual(out.getvalue(), "bunny-60 for live at qp=28 on nvenc-d3d11 bin failed: no driver\n"
                                         "mini-metro-long for live at qp=28 on nvenc-d3d11 bin failed: no driver\n"
                                         "2 of 4 streams are wrong\n")

    def test_failures_show_the_log(self):
        with self.assertRaisesRegex(ValueError, "failed: broken"):
            encode.execute([sys.executable, "-c", "import sys; sys.exit('broken')"])

    def test_speed_and_report(self):
        stream = Path(self.tmp.name) / "a.h264"
        stream.write_bytes(b"abc")
        with (patch.object(encode, "execute", execute), patch.object(encode, "check", return_value=True) as check,
              patch.dict(INPUTS, {STREAM.name: encode.replace(STREAM, path=stream)}),
              redirect_stdout(StringIO()) as out, redirect_stderr(StringIO())):
            found = self.cases(input=[STREAM.name, CLIP.name])
            self.assertTrue(encode.speed(self.args, found))
            self.args.threads = None
            self.assertTrue(encode.report(self.args))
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

    def test_quality_curves(self):
        self.args.action = "quality"
        bits, asked = {"wmedia": 1000, "x264": 1000}, []

        def run(args, case, backend, frames, metrics):
            asked.append(backend)
            step = int(case.point.split("=")[1]) // 1_000_000
            return {"kbps": step * bits["wmedia" if backend else "x264"], "psnr": step, "ssim": step, "vmaf": step}

        def rates(args, pairs):
            # All points of a curve are off by the same factor.
            return {name: 100 * (new[0][0] / old[0][0] - 1) for name, (old, new) in pairs.items()}
        commit = iter(("one", "two", "three"))
        self.patch(records, "versions", lambda _: version(next(commit)))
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
            self.assertFalse(encode.report(self.args))
            rows = encode.RECORDS.read(self.args.results)
            partial = [r for r in rows if not (r["commit"] == "two" and r["metric"] == "vmaf")]
            with self.assertRaisesRegex(ValueError, "missing quality"):
                encode.report_quality(self.args, partial)
            partial = [r for r in rows if not (r["commit"] == "two" and r["point"] == rows[0]["point"])]
            with self.assertRaisesRegex(ValueError, "incomplete previous"):
                encode.report_quality(self.args, partial)
            self.assertRaisesRegex(ValueError, "only the software", encode.measure_quality, self.args,
                                   self.cases(input=[STREAM.name]))
        text = out.getvalue()
        self.assertIn("| mini-metro-long | live | +0.0% / +0.0% / +0.0% |  |", text)
        self.assertIn("| mini-metro-long | live | +0.5% / +0.5% / +0.5% | +0.5% / +0.5% / +0.5% |", text)
        self.assertIn("mini-metro-long for live needs +1.5% / +1.5% / +1.5% since two", text)


if __name__ == "__main__":
    unittest.main()
