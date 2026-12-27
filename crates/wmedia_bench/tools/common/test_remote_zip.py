from io import BytesIO
from pathlib import Path
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch
import zipfile

import remote_zip

URL = "https://example.org/a.zip"


class RemoteZipTests(unittest.TestCase):
    def setUp(self):
        remote_zip.archive.cache_clear()
        self.addCleanup(remote_zip.archive.cache_clear)
        data = BytesIO()
        with zipfile.ZipFile(data, "w", zipfile.ZIP_DEFLATED) as file:
            file.writestr("folder/a.wav", b"sound" * 1000)
            file.writestr("folder/large.bin", bytes(range(256)) * 1000, zipfile.ZIP_STORED)
            file.writestr("b.wav", b"other", zipfile.ZIP_STORED)
        self.data, self.asked, self.status = data.getvalue(), 0, 206

    def answer(self, url, headers=None, method="GET"):
        self.assertEqual(url, URL)
        if method == "HEAD":
            return 200, {"Content-Length": str(len(self.data))}, b""
        first, last = map(int, headers["Range"].removeprefix("bytes=").split("-"))
        part = self.data[first:last + 1]
        self.asked += len(part)
        return self.status, {}, part

    def test_only_the_needed_parts_are_downloaded(self):
        with TemporaryDirectory() as folder, patch.object(remote_zip, "request", self.answer), \
                patch.object(remote_zip, "BLOCK", 1000):
            out = Path(folder) / "out"
            for name, right in (("a.wav", b"sound" * 1000), ("b.wav", b"other")):
                remote_zip.extract(URL, name, out)
                self.assertEqual(out.read_bytes(), right)
            self.assertLess(self.asked, 20_000)
            self.assertRaises(ValueError, remote_zip.extract, URL, "c.wav", out)

    def test_whole_answers_and_damage_are_errors(self):
        with TemporaryDirectory() as folder, patch.object(remote_zip, "request", self.answer):
            out = Path(folder) / "out"
            at = self.data.index(b"other")
            self.data = self.data[:at] + b"0ther" + self.data[at + 5:]
            self.assertRaises(zipfile.BadZipFile, remote_zip.extract, URL, "b.wav", out)
            remote_zip.archive.cache_clear()
            self.status = 200
            self.assertRaises(ValueError, remote_zip.extract, URL, "b.wav", out)
        self.assertRaises(ValueError, remote_zip.Remote, "http://example.org/a.zip")


if __name__ == "__main__":
    unittest.main()
