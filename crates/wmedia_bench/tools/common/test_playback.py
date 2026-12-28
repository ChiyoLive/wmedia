"""Checks for the complete-file bench which do not need media or a binary."""
from contextlib import redirect_stderr
from io import StringIO
import json
from pathlib import Path
import struct
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "file"))
import playback  # noqa: E402
sys.path.pop(0)


class Playback(unittest.TestCase):
    def test_empty_and_holdout_are_refused_before_measurement(self):
        with patch.object(playback, "run") as call, redirect_stderr(StringIO()):
            for args in (["check"], ["speed"], ["check", "--split", "test"],
                         ["check", "--input", "absent"], ["check", "--split", "dev", "--split", "dev"]):
                with self.assertRaises((ValueError, SystemExit)):
                    playback.main(args, "bench.py file", None)
            call.assert_not_called()

    def test_layout_changes_and_end(self):
        layout = [(0, 312, 32000, 1), (180, 492, 32000, 2)]
        self.assertEqual(playback.offset(layout, 185), 760)
        self.assertEqual(playback.tail_layout(layout, 185, 200), [(0, 497, 32000, 2)])
        self.assertEqual(playback.tail_layout(layout, 5, 200),
                         [(0, 317, 32000, 1), (175, 492, 32000, 2)])
        self.assertEqual(playback.tail_layout(layout, 200, 200), [])

    def test_late_rate_change(self):
        segments = [(0, 0, 16000, 1), (108544, 217088, 32000, 2)]
        self.assertEqual(playback.timestamp(segments, 108543), (108543, 16000))
        self.assertEqual(playback.timestamp(segments, 108544), (217088, 32000))
        self.assertEqual(playback.timestamp(segments, 108545), (217089, 32000))
        self.assertEqual(playback.timestamp(segments, 325632), (434176, 32000))

    def test_independent_tracks(self):
        row = dict(file_id="mixed", container="mp4", audio_tracks="2",
                   tracks_json=json.dumps([dict(kind="audio", codec="aac", track_id=2),
                                           dict(kind="video", codec="h264", track_id=1),
                                           dict(kind="audio", codec="aac", track_id=3)]))
        probe = dict(container="Mp4", audio_tracks="2", audio_0="2,aac", audio_1="3,aac")
        self.assertEqual([v for v, _ in playback.audio_tracks(row, probe, ["aac"])], [2, 3])
        with self.assertRaises(ValueError):
            list(playback.audio_tracks(row, probe | {"audio_0": "3,aac"}, []))

    def test_pcm_suffix_and_loop_disagreement(self):
        with TemporaryDirectory() as d:
            a, b = Path(d) / "a", Path(d) / "b"
            a.write_bytes(struct.pack("<fff", 1, -1, 0))
            b.write_bytes(struct.pack("<ff", -1, 1))
            self.assertEqual(playback.compare(a, b, 4, exact=False)["peak"], 1)
            with self.assertRaises(ValueError):
                playback.compare(a, b, 4)
            with self.assertRaises(ValueError):
                playback.compare(a, b, 0, exact=False)
            b.write_bytes(a.read_bytes() * 2)
            playback.split_replay(b, a)
            with b.open("ab") as f:
                f.write(b"x")
            with self.assertRaises(ValueError):
                playback.split_replay(b, a)
