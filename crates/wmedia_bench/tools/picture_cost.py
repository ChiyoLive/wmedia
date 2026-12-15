"""Count Annex B bytes by picture type, verifying each stream against a quality run."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile


def costs(encoder, directory, row):
    mode, clip, point = (row[k] for k in ("mode", "clip", "point"))
    tools = "modes" if mode == "zero" else "aq"
    height = "1080" if clip.endswith("1080") else "720"
    source = directory / (clip + ".yuv")
    if source.parent != directory or mode not in ("zero", "live", "recording"):
        raise ValueError("unknown input")
    with tempfile.TemporaryDirectory() as temp:
        cmd = [encoder, "--track", mode, tools, point, height, "120", source]
        subprocess.run(cmd, cwd=temp, check=True, stdout=subprocess.DEVNULL)
        stream = (Path(temp) / "stream.264").read_bytes()
        if hashlib.sha256(stream).hexdigest() != row["sha256"]:
            raise ValueError(f"unverified stream {mode} {clip} {point}")
        with (Path(temp) / "latency.csv").open() as file:
            packets = list(csv.DictReader(file))
    idr, inter = (sum(int(p["packet_bytes"]) for p in packets if p["idr"] == key)
                  for key in ("true", "false"))
    if len(packets) != 120 or idr + inter != len(stream) or not idr:
        raise ValueError(f"invalid packet accounting {mode} {clip} {point}")
    return [mode, clip, point, idr, inter, round(100 * idr / len(stream), 2)]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,idr_bytes,inter_bytes,idr_percent".split(","))
    with args.quality.open() as file:
        for row in csv.DictReader(file):
            if row["side"] == "wmedia":
                writer.writerow(costs(args.encoder.resolve(), args.directory.resolve(), row))


if __name__ == "__main__":
    main()
