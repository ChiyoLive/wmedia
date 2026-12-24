"""Train a Windows x86-64-v3 release build on three 120-frame 1080p I420 files."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile


ROOT = Path(__file__).resolve().parents[5]
TARGET = "x86_64-pc-windows-msvc"
POINTS = (("live", 8000000), ("recording", 27), ("recording", 32), ("zero", 8000000))


def build(work, flags, cli):
    env = os.environ.copy()
    env.pop("RUSTFLAGS", None)
    env.update(CARGO_ENCODED_RUSTFLAGS="\x1f".join(["-C", "target-cpu=x86-64-v3", "-C", flags]),
               CARGO_PROFILE_RELEASE_LTO="thin", CARGO_PROFILE_RELEASE_CODEGEN_UNITS="1")
    binary = "wmedia" if cli else "wmedia_bench"
    package = ["-p", "wmedia_cli"] if cli else ["-p", "wmedia_bench", "--features", "rayon"]
    subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET,
                    "--target-dir", work, *package, "--bin", binary], cwd=ROOT, env=env, check=True)
    return work / TARGET / "release" / (binary + ".exe")


def encode(exe, clips, tmp, cfg):
    hashes = {}
    for track, point in POINTS:
        preset = cfg[track]
        env = {k: v for k, v in os.environ.items()
               if not k.startswith("WMEDIA_BENCH_") and k != "LLVM_PROFILE_FILE"}
        env.update({"WMEDIA_BENCH_" + k: v for k, v in preset["options"].items()})
        for clip in clips:
            stream = tmp / "stream.264"
            if exe.name == "wmedia.exe":
                # The CLI creates a new file and uses mac-dev3 internally.
                stream.unlink(missing_ok=True)
                rate = "--crf" if track == "recording" else "--bitrate"
                cmd = [exe, "--mode", track, rate, str(point), "--raw", "1920x1080@60", clip, stream]
            else:
                cmd = [exe, "enc", "h264", "track", track, preset["tools"], str(point), "1080", "120", clip]
            subprocess.run(cmd, cwd=tmp, env=env, check=True)
            hashes[track, point, clip.name] = hashlib.sha256(stream.read_bytes()).hexdigest()
    return hashes


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", action="store_true", help="train and build the wmedia CLI")
    parser.add_argument("inputs", type=Path, help="directory with game1080.yuv, camera1080.yuv and screen1080.yuv")
    args = parser.parse_args()
    clips = [args.inputs.resolve() / f"{name}1080.yuv" for name in ("game", "camera", "screen")]
    for clip in clips:
        if not clip.is_file() or clip.stat().st_size != 1920 * 1080 * 3 // 2 * 120:
            parser.error(f"expected 120 frames of 1920x1080 I420 in {clip}")
    sysroot = subprocess.check_output(["rustc", "--print", "sysroot"], cwd=ROOT, text=True).strip()
    prof = Path(sysroot) / "lib/rustlib" / TARGET / "bin/llvm-profdata.exe"
    if not prof.is_file():
        parser.error("use an MSVC x86-64 host and run rustup component add llvm-tools-preview")
    cfg = json.loads((ROOT / "crates/wmedia_bench/presets/video/enc/h264/mac-dev3.json").read_bytes())
    work = ROOT / "target/windows-pgo"
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=work) as directory:
        tmp = Path(directory)
        trainer = build(work, f"profile-generate={tmp}", args.cli)
        expected = encode(trainer, clips, tmp, cfg)
        profile = tmp / "training.profdata"
        subprocess.run([prof, "merge", "-o", profile, *tmp.glob("*.profraw")], check=True)
        exe = build(work, f"profile-use={profile}", args.cli)
        if expected != encode(exe, clips, tmp, cfg):
            raise RuntimeError("training and optimized bitstreams differ")
    print(exe)


if __name__ == "__main__":
    main()
