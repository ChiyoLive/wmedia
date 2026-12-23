import array
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path
from unittest.mock import patch

import aac


class AacTests(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = Path(folder.name)

    def fake(self, stderr="", row="x.f32,1024,-1.5,-2,-3,0.5,-4,-5"):
        """Stand in for the encoder, FFmpeg and the ear model."""
        def run(*args, **kwargs):
            for a in args:
                if isinstance(a, Path) and a.suffix in (".aac", ".f32") and not a.exists():
                    a.write_bytes(bytes(16_000))
            return subprocess.CompletedProcess(args, 0, f"header\n{row}\n", stderr)
        return patch.object(aac, "run", run)

    def pcm(self, seconds=1):
        path = self.folder / "clip.f32"
        path.write_bytes(bytes(aac.RATE * 8 * seconds))
        return path

    def test_synthetic_clip_is_repeatable_stereo_within_range(self):
        a, b = self.folder / "a.f32", self.folder / "b.f32"
        aac.synthetic(a)
        aac.synthetic(b)
        self.assertEqual(a.read_bytes(), b.read_bytes())
        samples = array.array("f", a.read_bytes())
        self.assertEqual(len(samples), aac.RATE * 12 * 2)
        self.assertLessEqual(max(map(abs, samples)), 1)
        self.assertFalse(any(samples[:4000]), "the first click must follow silence")
        self.assertNotEqual(samples[::2], samples[1::2])

    def test_rate_and_noise_columns_survive_commas_in_paths(self):
        with self.fake(row="C:/a,b/x.f32,1024,-1.5,-2,-3,0.5,-4,-5"):
            row = aac.quality("wmedia", self.pcm(), 128_000, self.folder)
        self.assertEqual([row[f] for f in aac.FIELDS], [-1.5, -2, -3, 0.5, -4, -5])
        self.assertAlmostEqual(row["kbps"], 128)

    def test_streams_with_decoder_warnings_are_rejected(self):
        with self.fake(stderr="invalid band type"), self.assertRaises(SystemExit):
            aac.quality("wmedia", self.pcm(), 128_000, self.folder)

    def test_means_keep_encoders_and_targets_apart(self):
        def row(encoder, target, value):
            return {"encoder": encoder, "target": target, "kbps": value, **dict.fromkeys(aac.FIELDS, -value)}
        rows = [row("wmedia", 96, 1), row("wmedia", 96, 3), row("wmedia", 128, 50), row("aac", 96, 70)]
        self.assertEqual(aac.mean(rows, "wmedia", 96), [2] + [-2] * len(aac.FIELDS))

    @unittest.skipUnless(shutil.which("ffmpeg") and (aac.BIN / f"encode_aac{aac.EXE}").exists()
                         and (aac.BIN / f"audio_quality{aac.EXE}").exists(), "requires FFmpeg and built examples")
    def test_more_bits_leave_less_noise(self):
        pcm = self.folder / "synthetic.f32"
        aac.synthetic(pcm)
        low, high = (aac.quality("wmedia", pcm, rate, self.folder) for rate in (64_000, 192_000))
        self.assertLess(low["kbps"], high["kbps"])
        self.assertLess(high["total"], low["total"] - 3)


if __name__ == "__main__":
    unittest.main()
