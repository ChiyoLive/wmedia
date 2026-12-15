"""Count Annex B bytes by picture type, verifying each stream against a quality run."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile


def costs(encoder, directory, row, b_frames, mb_tree=False):
    mode, clip, point = (row[k] for k in ("mode", "clip", "point"))
    tools = "modes" if mode == "zero" else "aq"
    if mode == "zero" and (b_frames or mb_tree):
        raise ValueError("B pictures and MB-tree require a buffered mode")
    if mb_tree:
        tools += "-tree"
    if b_frames:
        tools += "-b"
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
    result = [mode, clip, point, idr, inter, round(100 * idr / len(stream), 2)]
    if b_frames:
        # Only the B packet moves behind its display index in this
        # one-picture reorder schedule. The anchor moves ahead of it.
        b = [int(p["packet_bytes"]) for p in packets if int(p["pts"]) < int(p["frame"])]
        result.extend([len(b), sum(b)])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    parser.add_argument("--b-frames", action="store_true", help="count reordered aq-b outputs")
    parser.add_argument("--mb-tree", action="store_true", help="verify temporal AQ outputs")
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    columns = "mode,clip,point,idr_bytes,inter_bytes,idr_percent".split(",")
    writer.writerow(columns + (["b_count", "b_bytes"] if args.b_frames else []))
    with args.quality.open() as file:
        for row in csv.DictReader(file):
            if row["side"] == "wmedia":
                writer.writerow(costs(args.encoder.resolve(), args.directory.resolve(), row,
                                      args.b_frames, args.mb_tree))


if __name__ == "__main__":
    main()
