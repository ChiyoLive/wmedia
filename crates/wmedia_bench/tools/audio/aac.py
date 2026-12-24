"""Compare the AAC-LC encoder with other encoders on the same audio.

Every encoder gets the same 48 kHz stereo float input and target bitrate.
FFmpeg decodes all streams. The ear model of this crate then measures the
noise. Speed is the best of three single-threaded runs of the whole program,
so short clips understate it.
"""

import argparse
import array
import concurrent.futures
import csv
import math
import os
import random
import subprocess
import sys
import tempfile
import time
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
import corpus  # noqa: E402
from corpus_manifest import DEFAULT, SAMPLE_RATE, SPLITS, load, only  # noqa: E402

ROOT = Path(__file__).resolve().parents[4]
RATE = SAMPLE_RATE
FIELDS = ["total", "typical", "worst5", "disturbed", "transient_total", "transient_worst5"]


def run(*args, **kwargs):
    return subprocess.run([str(a) for a in args], check=True, capture_output=True, text=True, **kwargs)


def synthetic(path):
    """Clicks on silence, then plucked strings. Both are hard for transforms."""
    rng = random.Random(1)
    n = RATE * 12
    left, right = [0.0] * n, [0.0] * n
    t = 2000
    while t < n // 2:
        pan = rng.random()
        tones = [rng.uniform(1500, 7000) for _ in range(5)]
        for i in range(1500):
            v = sum(math.sin(2 * math.pi * f * i / RATE) for f in tones) * 0.15
            v = (v + rng.uniform(-0.6, 0.6)) * math.exp(-i / 200) * 0.6
            left[t + i] += v * (1 - pan * 0.7)
            right[t + i] += v * (0.3 + pan * 0.7)
        t += rng.randint(4000, 14000)
    t = n // 2
    while t < n:
        f, pan = 110 * 2 ** (rng.randint(0, 36) / 12), rng.random()
        parts = [(2 * math.pi * f * h / RATE, h**-0.7) for h in range(1, 13) if f * h < 16000]
        for i in range(min(24000, n - t)):
            v = 0.12 * math.exp(-i / 9000) * sum(g * math.sin(w * i) for w, g in parts)
            left[t + i] += v * (1 - pan * 0.6)
            right[t + i] += v * (0.4 + pan * 0.6)
        t += rng.randint(5000, 9000)
    pcm = array.array("f")
    for pair in zip(left, right):
        pcm.extend(max(-1.0, min(1.0, v)) for v in pair)
    path.write_bytes(pcm.tobytes())


def encode(encoder, pcm, out, bitrate):
    if encoder == "wmedia":
        run(BIN / f"encode_aac{EXE}", pcm, out, RATE, 2, bitrate)
    else:
        run("ffmpeg", "-v", "error", "-y", "-threads", 1, "-f", "f32le", "-ar", RATE, "-ac", 2, "-i", pcm,
            "-c:a", encoder, "-b:a", bitrate, "-threads", 1, "-f", "adts", out)


def quality(encoder, pcm, bitrate, folder):
    stream = folder / f"{pcm.stem}.{encoder}.{bitrate}.aac"
    decoded = stream.with_suffix(".f32")
    encode(encoder, pcm, stream, bitrate)
    result = run("ffmpeg", "-v", "error", "-y", "-f", "aac", "-i", stream, "-f", "f32le", decoded)
    if result.stderr:
        sys.exit(f"{stream.name} does not decode cleanly:\n{result.stderr}")
    row = run(BIN / f"audio_quality{EXE}", pcm, RATE, 2, decoded).stdout.splitlines()[1]
    values = [float(v) for v in row.rsplit(",", len(FIELDS))[1:]]
    seconds = pcm.stat().st_size / 8 / RATE
    decoded.unlink()
    return {"clip": pcm.stem, "encoder": encoder, "target": bitrate,
            "kbps": stream.stat().st_size * 8 / seconds / 1000, **dict(zip(FIELDS, values))}


def locked_inputs(manifest, root, split, clips=()):
    """Prepared sound from the shared corpus, checked against the lock. Never downloads."""
    pinned = load(manifest.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(manifest), pinned)
    rows = {k: r for k, r in only(pinned, "audio").items() if r["split"] == split and (not clips or k in clips)}
    if missing := set(clips).difference(rows):
        raise ValueError(f"no sound in {split}: {', '.join(sorted(missing))}")
    if not rows:
        raise ValueError(f"no locked sound for {split}")
    for row in rows.values():
        path = corpus.audio_path(row, root)
        corpus.sound(row, path)
        yield path


def mean(rows, encoder, bitrate):
    own = [r for r in rows if r["encoder"] == encoder and r["target"] == bitrate]
    return [sum(r[f] for r in own) / len(own) for f in ["kbps", *FIELDS]]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("clips", nargs="*", type=Path, help="any audio or video files")
    parser.add_argument("--split", choices=SPLITS, help="also use the sound clips of this corpus split")
    parser.add_argument("--clip", action="append", default=[], help="with --split, only these clips")
    parser.add_argument("--manifest", type=Path, default=DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--seconds", type=float, default=30, help="use at most this much of each given file")
    parser.add_argument("--bitrate", type=int, action="append", help="repeatable, default 128000")
    parser.add_argument("--encoder", action="append", help="FFmpeg encoder names, default aac")
    parser.add_argument("--jobs", type=int, default=max(1, (os.cpu_count() or 2) // 2))
    parser.add_argument("--csv", type=Path)
    args = parser.parse_args()
    if args.clip and not args.split:
        parser.error("--clip requires --split")
    try:
        locked = list(locked_inputs(args.manifest, args.root.expanduser(), args.split, args.clip)) if args.split else []
    except (OSError, ValueError) as error:
        parser.error(str(error))
    encoders = ["wmedia", *(args.encoder or ["aac"])]
    for package, example in (("wmedia_audio", "encode_aac"), ("wmedia_bench", "audio_quality")):
        subprocess.run(["cargo", "build", "--release", "--locked", "-p", package, "--example", example],
                       cwd=ROOT, check=True)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        inputs = [folder / "synthetic.f32"]
        synthetic(inputs[0])
        for i, clip in enumerate(args.clips):
            inputs.append(folder / f"{i}-{clip.stem}.f32")
            run("ffmpeg", "-v", "error", "-t", args.seconds, "-i", clip, "-map", "0:a:0",
                "-ar", RATE, "-ac", 2, "-f", "f32le", inputs[-1])
        inputs += locked
        rows = []
        for bitrate in args.bitrate or [128_000]:
            jobs = [(e, pcm, bitrate, folder) for pcm in inputs for e in encoders]
            with concurrent.futures.ThreadPoolExecutor(args.jobs) as pool:
                rows += pool.map(lambda job: quality(*job), jobs)
            # Nothing else runs while timing.
            longest = max(inputs, key=lambda p: p.stat().st_size)
            seconds = longest.stat().st_size / 8 / RATE
            print(f"\n{bitrate // 1000} kbit/s, mean of {len(inputs)} clips, noise-to-mask ratio in dB (lower is better)")
            print(f"{'encoder':10}{'kbit/s':>8}" + "".join(f"{f:>18}" for f in FIELDS) + f"{'x realtime':>12}")
            for e in encoders:
                average = mean(rows, e, bitrate)
                spent = []
                for _ in range(3):
                    start = time.perf_counter()
                    encode(e, longest, folder / "speed.aac", bitrate)
                    spent.append(time.perf_counter() - start)
                print(f"{e:10}{average[0]:8.1f}" + "".join(f"{v:18.2f}" for v in average[1:])
                      + f"{seconds / min(spent):12.0f}")
    if args.csv:
        with args.csv.open("w", newline="", encoding="utf-8") as f:
            writer = csv.DictWriter(f, rows[0])
            writer.writeheader()
            writer.writerows(rows)


BIN = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "release/examples"
EXE = ".exe" if os.name == "nt" else ""
if __name__ == "__main__":
    main()
