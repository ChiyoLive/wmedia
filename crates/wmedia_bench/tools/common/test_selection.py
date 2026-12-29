"""Exercise CLI boundaries without opening any locked media."""
from argparse import Namespace
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

import selection

CLI = Path(__file__).resolve().parents[1] / "bench.py"


class SelectionTests(unittest.TestCase):
    def test_all_measurements_require_a_selection(self):
        for command in ("video enc h264 speed", "video dec h264 check", "video dec h265 check", "audio enc aac speed", "mux mp4 speed",
                        "audio dec opus speed", "audio enc opus speed", "video dec vp8 speed", "video dec vp9 speed",
                        "mux fmp4 check", "mux flv speed", "mux ts speed", "video enc h264 quality", "audio enc aac quality",
                        "video scale check",
                        "video enc h264 screen --mode zero --output nowhere",
                        "video enc h264 accept --mode recording --output nowhere"):
            with self.subTest(command=command):
                result = subprocess.run([sys.executable, "-B", CLI, *command.split()], capture_output=True, text=True)
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("choose at least one --input", result.stderr)
                self.assertNotIn("Traceback", result.stderr)

    def test_selection_is_exact_in_lock_order(self):
        def selected(*args):
            return list(selection.clips("video", selection.DEFAULT, *args))
        self.assertEqual(selected(None, ["csgo-turn", "camera720"]), ["camera720", "csgo-turn"])
        for splits, names in ((None, None), (["regression"], ["csgo-turn"]), (None, ["missing"]),
                              (None, ["sintel-sound"]), (["validation"], None), (["test"], None)):
            with self.assertRaises(ValueError):
                selected(splits, names)
        for name, row in selection.pinned(selection.DEFAULT, "video").items():
            if row["split"] not in selection.DEVELOPMENT:
                with self.assertRaises(ValueError):
                    selected(None, [name])

    def test_unknown_duplicate_and_mismatched_selections_fail(self):
        with self.assertRaisesRegex(ValueError, "duplicate"):
            selection.require(Namespace(input=["one", "one"]))
        with self.assertRaisesRegex(ValueError, "select raw"):
            selection.require(Namespace(input=[], split=["dev"], set="speed"))
        self.assertEqual(list(selection.encoded(Namespace(input=["bunny-60"], set="speed"))), ["bunny-60"])
        with self.assertRaisesRegex(ValueError, "unmatched"):
            selection.encoded(Namespace(input=["bunny-60"], set="conformance"))
        # Each component takes only its own format.
        h265 = Namespace(input=["jellyfish-h265-10m"], set=None)
        self.assertEqual(list(selection.encoded(h265, codec="h265")), h265.input)
        with self.assertRaisesRegex(ValueError, "unmatched"):
            selection.encoded(h265)

    def test_only_selected_stream_is_checked_before_timing(self):
        with TemporaryDirectory() as tmp:
            args = Namespace(input=["bunny-60"], set=None, root=Path(tmp))
            selected = selection.encoded(args)
            path = selection.streams.stream_path(selected["bunny-60"], args.root)
            path.parent.mkdir(parents=True)
            path.write_bytes(b"bad")
            with self.assertRaisesRegex(ValueError, "SHA-256"):
                selection.checked_streams(args)
            with patch.object(selection.corpus, "digest") as checked:
                self.assertEqual(selection.checked_streams(args), selected)
                checked.assert_called_once_with(path, selected["bunny-60"]["stream_sha256"])
            self.assertEqual(selection.stream_filter(Namespace(input=["retired"], set=None)), ["retired"])
