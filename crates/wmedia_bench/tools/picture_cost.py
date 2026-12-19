"""Count Annex B bytes by picture type, verifying each stream against a quality run."""
import argparse
import csv
import hashlib
from pathlib import Path
import subprocess
import sys
import tempfile

import corpus
from corpus_manifest import SPLITS
from tracks import geometry_arg, locked_inputs


def picture_types(packets, limit):
    # The benchmark assigns consecutive PTS from zero. Each anchor starts a
    # group and all following pictures with lower PTS belong to it. A reference
    # midpoint can have PTS equal to its decode index in a three-B group.
    order = [int(p["pts"]) for p in packets]
    if sorted(order) != list(range(len(order))):
        raise ValueError("expected consecutive benchmark PTS")
    anchor = -1
    kinds = []
    for index, (pts, packet) in enumerate(zip(order, packets)):
        if index > anchor:
            if not index <= pts <= index + limit:
                raise ValueError("invalid anchor interval")
            anchor = pts
            kinds.append("idr" if packet["idr"] == "true" else "p")
        else:
            if pts >= anchor or packet["idr"] == "true":
                raise ValueError("invalid B group")
            kinds.append("b")
    return kinds


def breakdown(packets, limit, details):
    kinds = picture_types(packets, limit)
    result = []
    if limit:
        sizes = [int(p["packet_bytes"]) for p, k in zip(packets, kinds) if k == "b"]
        result.extend([len(sizes), sum(sizes)])
    if details:
        for kind in ("idr", "p", "b"):
            qps = [int(p["slice_qp"]) for p, k in zip(packets, kinds) if k == kind]
            if kind != "b":
                result.append(len(qps))
            if kind != "b" or limit:
                result.append(round(sum(qps) / len(qps), 3) if qps else "")
    return result


def costs(encoder, source, geometry, frames, row, b_frames, mb_tree, rdo, angles, details):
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
    if mode not in ("zero", "live", "recording"):
        raise ValueError("unknown input")
    with tempfile.TemporaryDirectory() as temp:
        cmd = [encoder, "--track", mode, tools, point, str(geometry), str(frames), source, "--legacy-gop"]
        subprocess.run(cmd, cwd=temp, check=True, stdout=subprocess.DEVNULL)
        stream = (Path(temp) / "stream.264").read_bytes()
        if hashlib.sha256(stream).hexdigest() != row["sha256"]:
            raise ValueError(f"unverified stream {mode} {clip} {point}")
        with (Path(temp) / "latency.csv").open() as file:
            packets = list(csv.DictReader(file))
    idr, inter = (sum(int(p["packet_bytes"]) for p in packets if p["idr"] == key)
                  for key in ("true", "false"))
    if len(packets) != frames or idr + inter != len(stream) or not idr:
        raise ValueError(f"invalid packet accounting {mode} {clip} {point}")
    result = [mode, clip, point, idr, inter, round(100 * idr / len(stream), 2)]
    return result + breakdown(packets, b_frames, details)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("directory", type=Path, nargs="?", help="fixed 120-frame regression inputs")
    parser.add_argument("--split", choices=SPLITS, help="verify native clips in this locked split")
    parser.add_argument("--root", type=Path, help="prepared corpus cache for --split")
    parser.add_argument("--details", action="store_true", help="include counts and mean slice QPs")
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--b-frames", dest="b_frames", action="store_const", const=1,
                       default=0, help="count reordered aq-b outputs")
    group.add_argument("--max-b-frames", dest="b_frames", type=int, choices=[1, 2, 3])
    parser.add_argument("--rdo", action="store_true")
    parser.add_argument("--angles", action="store_true")
    parser.add_argument("--mb-tree", action="store_true", help="verify temporal AQ outputs")
    args = parser.parse_args()
    if bool(args.directory) == bool(args.split) or (args.root and not args.split):
        parser.error("provide a directory or use --split with optional --root")
    with args.quality.open() as file:
        rows = [row for row in csv.DictReader(file) if row["side"] == "wmedia"]
    if not rows:
        parser.error("no candidate streams")
    clips = {r["clip"] for r in rows}
    inputs = {}
    if (args.split or args.details) and any(r["mode"] == "zero" for r in rows):
        parser.error("--split and --details require Live or Recording")
    if args.split:
        root = (args.root or corpus.cache_root()).expanduser()
        for path, width, height, fps, frames in locked_inputs(args.split, root, clips):
            inputs[path.stem] = path.resolve(), geometry_arg(width, height, fps), frames
        if clips - inputs.keys():
            parser.error(f"clips outside selected split: {sorted(clips - inputs.keys())}")
    else:
        directory = args.directory.resolve()
        for clip in clips:
            source = directory / (clip + ".yuv")
            if source.parent != directory:
                parser.error(f"expected fixed input, got {clip}")
            inputs[clip] = source, 1080 if clip.endswith("1080") else 720, 120
    writer = csv.writer(sys.stdout, lineterminator="\n")
    columns = "mode,clip,point,idr_bytes,inter_bytes,idr_percent".split(",")
    if args.b_frames:
        columns.extend(["b_count", "b_bytes"])
    if args.details:
        columns.extend("idr_count idr_mean_qp p_count p_mean_qp".split())
        if args.b_frames:
            columns.append("b_mean_qp")
    writer.writerow(columns)
    for row in rows:
        writer.writerow(costs(args.encoder.resolve(), *inputs[row["clip"]], row,
                              args.b_frames, args.mb_tree, args.rdo, args.angles, args.details))


if __name__ == "__main__":
    main()
