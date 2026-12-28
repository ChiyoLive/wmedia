"""Offline checks for pinned downloads, build reuse and read-only reference selection."""
import hashlib
import json
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

import corpus
import references


class ReferenceTests(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.cache = Path(tmp.name)
        self.archives = self.cache / "sources"
        self.archives.mkdir()
        self.archive = self.archives / "opus-1.tar.gz"
        self.archive.write_bytes(b"test archive")
        self.pin = references.Pin("1", "https://example.invalid/opus-1.tar.gz", corpus.digest(self.archive))
        self.enterContext(patch.dict(references.PINS, libopus=self.pin))
        self.enterContext(patch.object(references.platform, "machine", return_value="x86_64"))
        self.enterContext(patch.object(references.platform, "system", return_value="Linux"))

    def test_bad_source_never_reaches_the_build(self):
        self.archive.write_bytes(b"damaged")
        with patch.object(references, "build") as build, patch.object(references, "toolchain"):
            self.assertRaisesRegex(ValueError, "SHA-256", references.sync, "libopus", self.cache, self.archives, 2)
            build.assert_not_called()
        self.assertRaisesRegex(ValueError, "references sync", references.resolve, "libopus", self.cache)

    def test_macos_uses_a_desktop_sdk_for_the_native_architecture(self):
        with patch.object(references.platform, "system", return_value="Darwin"):
            for arch, release, target in (("arm64", "24.1.0", "arm64-darwin24-gcc"),
                                          ("x86_64", "25.1.0", "x86_64-darwin25-gcc"),
                                          ("arm64", "26.0.0", "arm64-darwin25-gcc")):
                with (patch.object(references.platform, "machine", return_value=arch),
                      patch.object(references.platform, "release", return_value=release)):
                    self.assertIn("--target=" + target, references.recipe("libvpx")["options"])
                    self.assertEqual(references.recipe("libopus")["product"], "libopus.0.dylib")

    def test_download_is_checked_before_publishing_and_rechecked_before_extraction(self):
        def download(cmd, check):
            self.assertTrue(check)
            Path(cmd[cmd.index("--output") + 1]).write_bytes(b"untrusted")
        with patch.object(references.subprocess, "run", side_effect=download):
            self.assertRaisesRegex(ValueError, "SHA-256", references.source, self.cache, self.pin, None)
        self.assertFalse((self.cache / "archives" / self.archive.name).exists())
        self.assertEqual(references.source(self.cache, self.pin, self.archives), self.archive)
        self.archive.write_bytes(b"new bytes")
        self.assertRaisesRegex(ValueError, "SHA-256", references.source, self.cache, self.pin, self.archives)

    @staticmethod
    def build(folder, spec, tools, archive, output, jobs):
        product, config = output / spec["product"], output / "config.h"
        product.write_bytes(b"native")
        config.write_text("#define OPUS_X86_MAY_HAVE_AVX2 1\n")
        return dict(recipe=spec, compiler=tools, features=references.features(spec, config.read_text()),
                    sha256=corpus.digest(product), config_sha256=corpus.digest(config))

    def test_cache_hits_need_no_network_and_speed_needs_no_compiler(self):
        with (patch.object(references, "build", side_effect=self.build) as build,
              patch.object(references, "toolchain", return_value={"version": "cc 1"}) as tools,
              patch.object(references.subprocess, "run", side_effect=AssertionError)):
            path, identity, info = references.sync("libopus", self.cache, self.archives, 1)
            self.assertEqual(references.sync("libopus", self.cache, None, 6), (path, identity, info))
            self.assertEqual(build.call_count, 1)
            tools.return_value = {"version": "cc 2"}
            newer = references.sync("libopus", self.cache, self.archives, 6)
            self.assertNotEqual(newer[1], identity)
            self.assertEqual(build.call_count, 2)
            tools.side_effect = AssertionError
            self.assertEqual(references.resolve("libopus", self.cache), newer)
            newer[0].write_bytes(b"tampered")
            self.assertRaisesRegex(ValueError, "SHA-256", references.resolve, "libopus", self.cache)
            self.assertEqual(corpus.digest(path), hashlib.sha256(b"native").hexdigest())

    def test_failed_rebuild_preserves_the_active_version(self):
        with (patch.object(references, "build", side_effect=self.build) as build,
              patch.object(references, "toolchain", return_value={"version": "cc 1"}) as tools):
            old = references.sync("libopus", self.cache, self.archives, 1)
            tools.return_value = {"version": "cc 2"}
            build.side_effect = ValueError("failed configure")
            self.assertRaises(ValueError, references.sync, "libopus", self.cache, self.archives, 2)
            self.assertEqual(references.resolve("libopus", self.cache), old)
            (old[0].parent / "build.json").write_text(json.dumps(old[2] | {"compiler": tools.return_value}))
            self.assertRaisesRegex(ValueError, "metadata", references.resolve, "libopus", self.cache)

    def test_libyuv_requires_native_simd_and_pins_the_driver(self):
        for arch, feature in (("x86_64", "AVX2"), ("arm64", "NEON")):
            with patch.object(references.platform, "machine", return_value=arch):
                spec = references.recipe("libyuv")
            self.assertEqual(spec["driver"], corpus.digest(references.YUV_DRIVER))
            self.assertIn("-DCMAKE_CXX_FLAGS=-DLIBYUV_UNLIMITED_BT709", spec["options"])
            self.assertEqual(references.features(spec, f"#define HAVE_{feature} 1"), ["HAVE_" + feature])
            self.assertRaises(ValueError, references.features, spec, "")

    def test_missing_simd_or_high_bit_depth_is_rejected(self):
        for arch, kernel in (("arm64", "NEON"), ("x86_64", "AVX2")):
            spec = {"name": "libvpx", "arch": arch}
            header = (f"#define HAVE_{kernel} 1\n#define CONFIG_VP8_DECODER 1\n#define CONFIG_VP9_DECODER 1\n"
                      "#define CONFIG_MULTITHREAD 1\n#define CONFIG_VP9_HIGHBITDEPTH 1\n")
            self.assertIn("HAVE_" + kernel, references.features(spec, header))
            self.assertRaises(ValueError, references.features, spec, header.replace(kernel, "SLOW"))
            self.assertRaises(ValueError, references.features, spec, header.replace("HIGHBITDEPTH 1", "HIGHBITDEPTH 0"))


if __name__ == "__main__":
    unittest.main()
