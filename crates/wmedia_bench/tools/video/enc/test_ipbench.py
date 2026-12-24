"""Exercise I/P controls and independent syntax checks without native binaries."""
import csv
import unittest
from fractions import Fraction
from pathlib import Path
from unittest.mock import patch

import ipbench
import ipreport
import tracks


class Diagnostics(unittest.TestCase):
    @staticmethod
    def ladder():
        return [dict(clip="motion", profile="base", rc="qp", point=str(p), engine=name,
                     status="ok", kbps="1", psnr="30", ssim=".93", vmaf="78", min_qp=str(p),
                     max_qp=str(p), first_over="", peak_debt_bits="", sha256="a" * 64)
                for name in ipbench.ENGINES["base"] for p in ipbench.QPS]

    def test_report_requires_full_grid_and_matched_hashes(self):
        rows = self.ladder()
        for bad in ([], rows[:-1], rows + [rows[0]], rows[4:], [dict(r, ssim="nan") for r in rows]):
            with self.assertRaises(ValueError):
                ipreport.quality(bad)
        groups = ipreport.quality(rows)
        names = ipbench.ENGINES["base"]
        timing = [dict(clip="motion", profile="base", rc="qp", point="34", engine=name,
                       trial=i, fps=100 + i, cpu_s_per_s=1, rss_mib=48, sha256="a" * 64)
                  for i, order in enumerate([names, names[::-1], names]) for name in order]
        medians = ipreport.speed(groups, timing)
        self.assertEqual(medians[(("motion", "base", "qp"), "wmedia")], [101, 1, 48])
        for bad in (timing[:-1], [dict(timing[0], sha256="b" * 64), *timing[1:]]):
            with self.assertRaises(ValueError):
                ipreport.speed(groups, bad)

    def test_direct_reference_projects_only_matching_profiles(self):
        rows = self.ladder()
        for row in rows:
            if row["engine"] == "openh264":
                row["kbps"] = "2"
        groups = ipreport.quality(rows)
        with self.assertRaisesRegex(ValueError, "no complete comparison"):
            ipreport.curves(None, groups, "rusty-balanced")

        def compare(cmd, text):
            self.assertTrue(text)
            with cmd[-1].open() as table:
                projected = list(csv.DictReader(table))
            self.assertEqual(len(projected), 4 * 2 * (len(ipbench.ENGINES["base"]) - 1))
            for row in projected:
                self.assertEqual(row["kbps"], "2" if row["side"] == "reference" else "1")
            labels = sorted({row["clip"] for row in projected})
            return "clip,psnr_percent,ssim_percent,vmaf_percent\n" + "".join(
                f"{label},-50,-50,-50\n" for label in labels)

        with patch("ipreport.subprocess.check_output", side_effect=compare):
            rates = ipreport.curves(None, groups, "openh264")
        key = ("motion", "base", "qp")
        self.assertNotIn((key, "openh264"), rates)
        self.assertEqual(rates[key, "wmedia"], ["-50"] * 3)
        self.assertEqual(rates[key, "x264"], ["-50"] * 3)

    def test_point_and_native_rate(self):
        def cmd(profile, mode, point, engine):
            source = (Path("src"), 1920, 1080, Fraction(30000, 1001), 120)
            return ipbench.command(Path("bin"), source, profile, mode, point, engine, True)
        x = cmd("high", "qp", 28, "x264")
        for option, value in [("--threads", 1), ("--slices", 1), ("--ref", 1),
                              ("--qp", 28), ("--bframes", 0), ("--rc-lookahead", 0),
                              ("--fps", Fraction(30000, 1001)), ("--aq-mode", 0)]:
            self.assertEqual(x[x.index(option) + 1], value)
        self.assertEqual(cmd("base", "qp", 28, "wmedia-v1")[6:8], ["qp=28", "1920x1080@30000/1001"])
        self.assertEqual(cmd("base", "abr", 2000000, "openh264")[-3:], [30000, 1001, "ip-abr"])
        self.assertEqual(cmd("high", "abr", 2000000, "rusty-balanced")[-4:],
                         ["high", "balanced", "abr", 2000000])
        with self.assertRaises(ValueError):
            cmd("high", "qp", 28, "openh264")

    def test_readback_detects_silent_mismatch(self):
        log = """
        profile_idc 01000010 = 66
        entropy_coding_mode_flag 0 = 0
        max_num_ref_frames 010 = 1
        weighted_pred_flag 0 = 0
        pic_init_qp_minus26 1 = 0
        Packet: 101 bytes, key frame
        nal_unit_type 00101 = 5
        first_mb_in_slice 1 = 0
        slice_type 011 = 2
        slice_qp_delta 00100 = 2
        Packet: 73 bytes
        nal_unit_type 00001 = 1
        first_mb_in_slice 1 = 0
        slice_type 1 = 0
        slice_qp_delta 00100 = 2
        """
        self.assertEqual(ipbench.inspect(log, 2, "base", 28), ([101, 73], [28, 28]))
        for old, new in [("= 66", "= 77"), ("00100 = 2", "1 = 0"),
                         ("slice_type 1 = 0", "slice_type 010 = 1"),
                         ("00101 = 5", "00001 = 1"), ("Packet: 73", "Packet: 0"),
                         ("first_mb_in_slice", "ignored")]:
            with self.subTest(old=old), self.assertRaises(ValueError):
                ipbench.inspect(log.replace(old, new), 2, "base", 28)

    def test_capacity_and_recovery(self):
        # A full bucket allows 100 bytes, with 25 bytes refilled per frame.
        self.assertEqual(tracks.budget_debt([100, 25, 25], 800, 4), (None, 0))
        self.assertEqual(tracks.budget_debt([101, 30, 1, 32], 800, 4), (0, 48))
        self.assertEqual(tracks.budget_debt([1, 101], 800, 4), (1, 8))
        self.assertEqual(tracks.budget_debt([1, 149, 5], 1192, Fraction(30000, 1001)), (None, 0))
        with self.assertRaises(ValueError):
            tracks.budget_debt([0], 800, 4)

    def test_only_reviewed_splits_before_media_io(self):
        for selection in (["dev", "hold"], ["sound"], ["unknown"], ["dev", "dev"], []):
            with (patch.object(ipbench.corpus, "load", return_value={
                    "dev": dict(split="dev", media="video"), "hold": dict(split="validation", media="video"),
                    "sound": dict(split="dev", media="audio")}),
                  patch.object(ipbench.corpus, "check_pair"),
                  patch.object(ipbench.corpus, "pixels") as pixels):
                with self.assertRaises(ValueError):
                    list(ipbench.inputs(Path("file.csv"), Path("cache"), selection))
                pixels.assert_not_called()
