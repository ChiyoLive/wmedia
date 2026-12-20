"""Checks for matched-rate, decoded picture accounting."""
import unittest

import picture_roles as pr


class RoleTests(unittest.TestCase):
    @staticmethod
    def table(a, b):
        return {("clip", p, side): {"kbps": str(rate)}
                for side, series in zip(pr.SIDES, (a, b))
                for p, rate in enumerate(series)}

    def test_separate_brackets_on_the_same_log_rate(self):
        rows = self.table([160, 80, 40], [80, 40, 20])
        a, b = pr.brackets(rows, "recording", "clip")
        self.assertEqual(a[3], b[3])
        self.assertAlmostEqual(a[3] ** 2, 3200)
        self.assertEqual(a[4:6], (2, 1))
        self.assertEqual(b[4:6], (1, 0))
        self.assertAlmostEqual(a[-1], 0.5)
        self.assertAlmostEqual(b[-1], 0.5)

    def test_missing_ambiguous_and_nonoverlapping_sweeps(self):
        for a, b in [([4], [4]), ([4, 1], [4, 2, 1]), ([4, 1], [4, 4]),
                     ([2, 1], [4, 2]), ([2, 1], [4, 3])]:
            with self.subTest(a=a, b=b), self.assertRaises(ValueError):
                list(pr.brackets(self.table(a, b), "recording", "clip"))

    def test_preserve_missing_role_at_either_end(self):
        a = dict(n=2, sd=None)
        b = dict(n=4, sd=1)
        self.assertEqual(pr.interpolate(a, b, 0.25), dict(n=2.5, sd=None))
        self.assertEqual(pr.interpolate(a, b, 1), b)
        with self.assertRaises(ValueError):
            pr.interpolate(a, b, -0.1)

    @staticmethod
    def packet(order):
        data = b""
        decode = {}
        for key, kind, header in order:
            # Two slices and an AUD in each access unit.
            packet = b"\0\0\0\1\x09\xf0" + (b"\0\0\1" + bytes([header, 128])) * 2
            decode[key] = dict(pkt_pos=str(len(data)), pkt_size=str(len(packet)), pict_type=kind)
            data += packet
        return data, [decode[k] for k in sorted(decode)]

    def test_midpoint_is_a_reference_and_disposable_p_is_not(self):
        data, frames = self.packet([(0, "I", 0x65), (4, "P", 0x41), (2, "B", 0x21),
                                    (1, "B", 1), (3, "P", 1)])
        grids = [(k, i, 1) for i, k in enumerate("IBBPP")]
        row = pr.measurements(pr.roles(data, frames), grids, 5)
        self.assertEqual(row["intra_percent"], 20)
        self.assertEqual(row["ref_p_percent"], 20)
        self.assertEqual(row["ref_b_percent"], 20)
        self.assertEqual(row["inter_ref_percent"], 40)
        self.assertEqual(row["disposable_percent"], 40)
        self.assertEqual(row["inter_ref_qp"], 3)
        self.assertEqual(row["disposable_qp"], 2)
        self.assertEqual(row["disposable_pictures"], 2)
        with self.assertRaises(ValueError):
            pr.measurements(pr.roles(data, frames), grids[:-1], 5)
        with self.assertRaises(ValueError):
            pr.measurements(pr.roles(data, frames), grids[::-1], 5)

    def test_invalid_stream_fails_closed(self):
        data, frames = self.packet([(0, "I", 0x65), (1, "P", 0x41)])
        for stream in [data[:-1], data + b"\0", data.replace(b"\x41", b"\x01", 1),
                       data.replace(b"\x41", b"\x06"), data.replace(b"\x65", b"\x05")]:
            with self.assertRaises(ValueError):
                list(pr.roles(stream, frames))
        frames[1]["pkt_pos"] = "0"
        with self.assertRaises(ValueError):
            list(pr.roles(data, frames))

    def test_fixed_width_qps_include_partial_macroblocks(self):
        text = "\n".join("[h264 @ abc] " + s for s in (
            "New frame, type: P", "   0", "   0  051", "  16  751"))
        grid, = pr.grids(text, 31, 17)
        self.assertEqual(grid[:2], ("P", 27.25))
        self.assertAlmostEqual(grid[2] ** 2, (2 * 51 ** 2 + 7 ** 2) / 4 - 27.25 ** 2)
        for log in [text.replace("16 ", "18 "), text.replace("51", "52"), text.rsplit("\n", 1)[0]]:
            with self.assertRaises(ValueError):
                list(pr.grids(log, 31, 17))

    def test_parser_messages_can_interleave_with_decoder_qps(self):
        text = ("[h264 @ one] New frame, type: B\n[h264 @ one]    0\n"
                "[h264 @ two] Decoding VUI\n[h264 @ one]    0  7\n")
        self.assertEqual(list(pr.grids(text, 16, 16)), [("B", 7, 0)])
        with self.assertRaises(ValueError):
            list(pr.grids(text + "[h264 @ two] New frame, type: P\n", 16, 16))


if __name__ == "__main__":
    unittest.main()
