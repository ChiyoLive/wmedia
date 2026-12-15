"""Count Annex B bytes by picture type, verifying each stream against a quality run."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile


def b_sizes(packets, limit):
    # The benchmark assigns consecutive PTS from zero. Each anchor starts a
    # group and all following pictures with lower PTS belong to it. A reference
    # midpoint can have PTS equal to its decode index in a three-B group.
    order = [int(p["pts"]) for p in packets]
    if sorted(order) != list(range(len(order))):
        raise ValueError("expected consecutive benchmark PTS")
    anchor = -1
    sizes = []
    for index, (pts, packet) in enumerate(zip(order, packets)):
        if index > anchor:
            if not index <= pts <= index + limit:
                raise ValueError("invalid anchor interval")
            anchor = pts
        else:
            if pts >= anchor or packet["idr"] == "true":
                raise ValueError("invalid B group")
            sizes.append(int(packet["packet_bytes"]))
    return sizes


def costs(encoder, directory, row, b_frames, mb_tree=False, rdo=False, angles=False):
    mode, clip, point = (row[k] for k in ("mode", "clip", "point"))
    tools = "modes" if mode == "zero" else "aq"
    if mode == "zero" and (b_frames or mb_tree or rdo or angles):
        raise ValueError("selected tools require a buffered mode")
    if mb_tree:
        tools += "-tree"
    if b_frames:
        tools += "-b" if b_frames == 1 else f"-b{b_frames}"
    if rdo:
        tools += "-rdo"
    if angles:
        tools += "-angles"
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
        b = b_sizes(packets, b_frames)
        result.extend([len(b), sum(b)])
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("directory", type=Path)
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--b-frames", dest="b_frames", action="store_const", const=1,
                       default=0, help="count reordered aq-b outputs")
    group.add_argument("--max-b-frames", dest="b_frames", type=int, choices=[1, 2, 3])
    parser.add_argument("--rdo", action="store_true")
    parser.add_argument("--angles", action="store_true")
    parser.add_argument("--mb-tree", action="store_true", help="verify temporal AQ outputs")
    args = parser.parse_args()
    writer = csv.writer(sys.stdout, lineterminator="\n")
    columns = "mode,clip,point,idr_bytes,inter_bytes,idr_percent".split(",")
    writer.writerow(columns + (["b_count", "b_bytes"] if args.b_frames else []))
    with args.quality.open() as file:
        for row in csv.DictReader(file):
            if row["side"] == "wmedia":
                writer.writerow(costs(args.encoder.resolve(), args.directory.resolve(), row,
                                      args.b_frames, args.mb_tree, args.rdo, args.angles))


if __name__ == "__main__":
    main()
