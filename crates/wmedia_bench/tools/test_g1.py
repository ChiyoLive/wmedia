"""Check the G1 scoring, centered I420 reads and unlabeled coverage."""
import io
import unittest

from g1 import ANCHORS, LENGTH, METHODS, SCENES, SIDE, coverage, crop, summarize


class G1Tests(unittest.TestCase):
    def test_crop_reads_center_luma_only(self):
        width, height = SIDE+6, SIDE+4
        stream = io.BytesIO()
        for t in range(LENGTH+2):
            for i in range(height):
                stream.write(bytes([255]*3 + [t if 2 <= i < height-2 else 255]*SIDE + [255]*3))
            stream.write(bytes([255])*(width*height//2))
        self.assertEqual(crop(stream, width, height, LENGTH+2),
                         b"".join(bytes([t])*SIDE**2 for t in range(1, LENGTH+1)))

    def test_incomplete_and_duplicate_tracks(self):
        rows = "".join(f"{m},{p},0,1" + ","*(LENGTH-3) + "\n"
                       for m in METHODS for p in ANCHORS).encode()
        self.assertEqual(list(coverage(rows)), [(m, "0.133333", "1.000000") for m in METHODS])
        for raw in (rows+rows, rows.split(b"\n", 1)[1]):
            with self.assertRaises(ValueError):
                list(coverage(raw))

    def test_gate_requires_defined_f1_and_complete_samples(self):
        rows = [dict(scene=s, frames=n, seed=k, method=m, tp=9 if s != "Noise" else 0,
                     fp=0, fn=2 if s != "Noise" else 0, returns=0, recovered=0, eligible=0, exact=0)
                for s in SCENES for m in METHODS for n in (8, 16) for k in (1, 2, 3)]
        scores = {(r[0], r[1]): r[5:] for r in summarize(rows)}
        self.assertEqual(scores["Pan", "visible"], ("0.900000", "", "", "pass"))
        self.assertEqual(scores["Noise", "visible"], ("", "", "", ""))
        with self.assertRaises(ValueError):
            list(summarize(rows[:-1]))
