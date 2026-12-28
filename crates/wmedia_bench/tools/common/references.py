"""Build private native benchmark controls. Only explicit sync may download or compile."""
import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile

import corpus
import process

YUV_DRIVER = Path(__file__).with_name("yuv_reference.cc")
VPX_DRIVER = Path(__file__).with_name("vpx_reference.c")


@dataclass(frozen=True)
class Pin:
    version: str
    url: str
    sha256: str


PINS = {
    "libyuv": Pin("0.0.1991.20261209",
                  "https://deb.debian.org/debian/pool/main/liby/libyuv/libyuv_0.0.1991.20261209.orig.tar.xz",
                  "5e8ecc7318701d292da96084392fee951660cd3f5249f29d321e9f46a44de34b"),
    "libopus": Pin("1.6.1", "https://downloads.xiph.org/releases/opus/opus-1.6.1.tar.gz",
                   "6ffcb593207be92584df15b32466ed64bbec99109f007c82205f0194572411a1"),
    "libvpx": Pin("1.17.0", "https://storage.googleapis.com/downloads.webmproject.org/releases/webm/libvpx-1.17.0.tar.gz",
                  "7f98aae5c52c46e85b7b26feabcab9b1554605e771bd1df1d6e6a00ee22fa8ed"),
}


def root():
    return Path(os.getenv("WMEDIA_REFERENCE_DIR") or "~/.cache/wmedia/references").expanduser().resolve()


def fingerprint(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True).encode()).hexdigest()


def recipe(name):
    pin = PINS[name]
    arch = platform.machine().lower()
    arch = {"aarch64": "arm64", "amd64": "x86_64"}.get(arch, arch)
    host = platform.system()
    if host not in ("Darwin", "Linux", "Windows") or arch not in ("arm64", "x86_64") or sys.byteorder != "little":
        raise ValueError(f"unsupported reference host {host} {arch}")
    if name == "libyuv":
        product = "yuv_reference" + (".exe" if os.name == "nt" else "")
        options = ["-DCMAKE_BUILD_TYPE=Release", "-DLIBYUV_DISABLE_JPEG=ON",
                   "-DCMAKE_CXX_FLAGS=-DLIBYUV_UNLIMITED_BT709"]
        if host == "Windows":
            options.extend(["-G", "MinGW Makefiles"])
    elif name == "libopus":
        product = {"Darwin": "libopus.0.dylib", "Linux": "libopus.so.0", "Windows": "libopus-0.dll"}[host]
        options = ["--enable-shared", "--disable-static", "--disable-doc", "--disable-extra-programs"]
    else:
        product = "vpx_reference" + (".exe" if os.name == "nt" else "")
        # In libvpx 1.17 the unnumbered arm64-darwin target selects the iPhone SDK.
        # The numbered Darwin 20..25 targets use the native macOS SDK on both CPUs.
        if host == "Darwin":
            major = int(platform.release().split(".")[0])
            if major < 20:
                raise ValueError("the libvpx reference requires macOS 11 or later")
            target = f"darwin{min(major, 25)}"
        else:
            target = {"Linux": "linux", "Windows": "win64"}[host]
        options = [f"--target={arch}-{target}-gcc", "--disable-tools", "--disable-examples", "--disable-docs",
                   "--disable-unit-tests", "--disable-vp8-encoder", "--disable-vp9-encoder",
                   "--enable-vp9-highbitdepth", "--enable-multithread", "--enable-runtime-cpu-detect"]
    # Bump the recipe revision for build changes not captured by these fields. A change
    # to the CLI or the Darwin toolchain must leave an existing Linux comparison intact.
    return dict(revision=1, name=name, source=vars(pin), system=host, arch=arch, product=product, options=options,
                cflags="-O3 -DNDEBUG", driver=corpus.digest(YUV_DRIVER) if name == "libyuv" else
                corpus.digest(VPX_DRIVER) if name == "libvpx" else "")


def directory(root, spec):
    return root / spec["name"] / spec["source"]["version"] / f"{spec['system']}-{spec['arch']}"


def source(root, pin, offline):
    """Check the archive even on a cache hit. Never extract bytes with another digest."""
    filename = pin.url.rsplit("/", 1)[1]
    path = (offline if offline is not None else root / "archives") / filename
    if not path.is_file() and offline is None:
        path.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=path.parent) as folder:
            tmp = Path(folder) / filename
            subprocess.run(["curl", "--disable", "--silent", "--show-error", "--fail", "--location", "--proto",
                            "=https", "--retry", "2", "--max-time", "300", "--output", tmp, pin.url], check=True)
            corpus.digest(tmp, pin.sha256)
            tmp.replace(path)
    corpus.digest(path, pin.sha256)
    return path


def toolchain(cxx=False):
    compiler = (os.environ.get("CXX") or "c++") if cxx else (os.environ.get("CC") or "cc")
    path = shutil.which(compiler)
    if not path:
        raise ValueError(f"missing native compiler {compiler}")
    def text(*flags):
        return subprocess.check_output([path, *flags], text=True).strip()
    return dict(cc=compiler, path=path, version=text("--version").splitlines()[0], target=text("-dumpmachine"))


def features(spec, header):
    enabled = set(re.findall(r"^#define (\w+) 1$", header, re.MULTILINE))
    x86 = spec["arch"] == "x86_64"
    if spec["name"] == "libyuv":
        required = {"HAVE_AVX2" if x86 else "HAVE_NEON"}
    elif spec["name"] == "libopus":
        required = {"OPUS_X86_MAY_HAVE_AVX2" if x86 else "OPUS_ARM_MAY_HAVE_NEON_INTR"}
    else:
        required = {"HAVE_AVX2" if x86 else "HAVE_NEON", "CONFIG_MULTITHREAD", "CONFIG_VP9_HIGHBITDEPTH",
                    "CONFIG_VP8_DECODER", "CONFIG_VP9_DECODER"}
    if missing := required - enabled:
        raise ValueError(f"reference lacks required optimizations or tools: {', '.join(sorted(missing))}")
    return sorted(key for key in enabled if key.startswith(("HAVE_", "CONFIG_", "OPUS_")))


def build(folder, spec, tools, archive, output, jobs):
    try:
        with tarfile.open(archive, "r:*") as file:
            file.extractall(folder, filter="data")
    except tarfile.TarError as error:
        raise ValueError(f"invalid reference archive: {error}") from error
    yuv = spec["name"] == "libyuv"
    project = folder / ("libyuv-" + spec["source"]["version"] if yuv else archive.name.removesuffix(".tar.gz"))
    # Deliberately leave user CFLAGS, LDFLAGS, make overrides and cross toolchains out.
    env = {k: os.environ[k] for k in ("PATH", "HOME", "TMPDIR", "TEMP", "TMP", "SystemRoot", "MSYSTEM",
                                        "COMSPEC", "PATHEXT") if k in os.environ}
    env.update(LC_ALL="C", CC=tools["cc"], CFLAGS=spec["cflags"])

    def run(*cmd):
        with (output / "build.log").open("a+") as log:
            print(*cmd, file=log, flush=True)
            done = subprocess.run(cmd, env=env, cwd=project, stdout=log, stderr=subprocess.STDOUT)
            if done.returncode:
                log.seek(0)
                raise ValueError(f"{spec['name']} build failed\n{log.read()[-2000:]}")

    if yuv:
        env.update(CC=tools["c"]["cc"], CXX=tools["cc"], CXXFLAGS=spec["cflags"])
        run("cmake", "-S", ".", "-B", "build", *spec["options"])
        run("cmake", "--build", "build", "--target", "yuv", "--parallel", str(jobs))
        product = output / spec["product"]
        run(tools["cc"], "-std=c++17", *spec["cflags"].split(), "-Iinclude", YUV_DRIVER,
            "build/libyuv.a", "-o", product)
        header = output / "config.h"
        header.write_text(subprocess.check_output([product, "features"], text=True, env=env))
        for notice in ("LICENSE", "PATENTS"):
            shutil.copyfile(project / notice, output / notice)
        return dict(recipe=spec, compiler=tools, features=features(spec, header.read_text()),
                    sha256=corpus.digest(product), config_sha256=corpus.digest(header))

    opus = spec["name"] == "libopus"
    run("sh", "./configure", *spec["options"])
    header = "config.h" if opus else "vpx_config.h"
    shutil.copyfile(project / header, output / header)
    flags = features(spec, (output / header).read_text())
    run("make", f"-j{jobs}", "libopus.la" if opus else "libvpx.a")
    product = output / spec["product"]
    if opus:
        shutil.copyfile(project / ".libs" / product.name, product)
    else:
        shutil.copyfile(VPX_DRIVER, project / "vpx_reference.c")
        run(tools["cc"], "-std=c11", *spec["cflags"].split(), "-I.", "vpx_reference.c", "libvpx.a",
            "-pthread", "-lm", "-o", product.name)
        shutil.copy(project / product.name, product)
    for license in (("COPYING",) if opus else ("LICENSE", "PATENTS")):
        shutil.copyfile(project / license, output / license)
    return dict(recipe=spec, compiler=tools, features=flags, sha256=corpus.digest(product),
                config_sha256=corpus.digest(output / header))


def resolve(name, cache=None):
    """Read-only, including on machines without the compiler or the original archive."""
    spec = recipe(name)
    parent = directory(cache or root(), spec)
    try:
        identity = (parent / "current").read_text().strip()
        if not re.fullmatch("[a-f0-9]{64}", identity):
            raise ValueError("invalid reference ID")
        folder = parent / identity
        manifest = json.loads((folder / "build.json").read_text())
        if fingerprint(manifest) != identity or manifest.get("recipe") != spec:
            raise ValueError("changed recipe or build metadata")
        path = folder / spec["product"]
        corpus.digest(path, manifest["sha256"])
        header = folder / ("vpx_config.h" if name == "libvpx" else "config.h")
        corpus.digest(header, manifest["config_sha256"])
        if features(spec, header.read_text()) != manifest["features"]:
            raise ValueError("changed native features")
        return path, identity, manifest
    except (OSError, ValueError, KeyError, TypeError, AttributeError) as error:
        raise ValueError(f"no verified {name} in {parent}: {error}. Run bench.py references sync {name}") from error


def sync(name, cache, offline, jobs):
    spec, tools = recipe(name), toolchain()
    if name == "libyuv":
        tools = toolchain(cxx=True) | {"c": tools, "cmake": subprocess.check_output(
            ["cmake", "--version"], text=True).splitlines()[0]}
    parent = directory(cache, spec)
    if (parent / "current").exists():
        try:
            old = resolve(name, cache)
        except ValueError:
            pass
        else:
            if old[2]["compiler"] == tools:
                return old
    archive = source(cache, PINS[name], offline)
    parent.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=parent) as tmp:
        folder = Path(tmp)
        output = folder / "out"
        output.mkdir()
        manifest = build(folder, spec, tools, archive, output, jobs)
        identity = fingerprint(manifest)
        (output / "build.json").write_text(json.dumps(manifest, indent=2) + "\n")
        published = parent / identity
        if not published.exists():
            output.rename(published)
        else:
            # Another process can publish the same build. Repair corrupted files atomically.
            for path in output.iterdir():
                path.replace(published / path.name)
        (folder / "current").write_text(identity + "\n")
        (folder / "current").replace(parent / "current")
    return resolve(name, cache)


def main(argv, prog, _component):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("action", choices=("sync", "status"))
    parser.add_argument("libraries", nargs="*", metavar="LIB", help="libopus, libvpx, libyuv (default all)")
    parser.add_argument("--root", type=Path, default=root(), help="private reference cache")
    parser.add_argument("--archive-dir", type=Path, help="use verified source archives here, never download")
    parser.add_argument("--jobs", type=int, default=process.available_cpus())
    args = parser.parse_args(argv)
    if args.jobs < 1 or args.action == "status" and args.archive_dir:
        parser.error("positive --jobs required, --archive-dir only applies to sync")
    if set(args.libraries) - PINS.keys():
        parser.error("expected libopus, libvpx or libyuv")
    cache = args.root.expanduser().resolve()
    offline = args.archive_dir.expanduser().resolve() if args.archive_dir else None
    for name in args.libraries or PINS:
        path, identity, manifest = (sync(name, cache, offline, args.jobs) if args.action == "sync"
                                    else resolve(name, cache))
        print(f"{name} {PINS[name].version} {manifest['compiler']['version']} {identity}\n{path}", flush=True)
