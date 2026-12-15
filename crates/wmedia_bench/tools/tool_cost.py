"""Compare two buffered tool sets at the track midpoints on one encoder build."""
import argparse
import csv
from pathlib import Path
import sys

from tracks import measure


def midpoints(path):
    points = {}
    with path.open() as file:
        for row in csv.DictReader(file):
            mode, clip = row["mode"], row["clip"]
            if row["side"] != "wmedia" or mode not in ("live", "recording"):
                continue
            height = 1080 if clip.endswith("1080") else 720
            point = 27 if mode == "recording" else (8000000 if height == 1080 else 4000000)
            key = mode, clip, height, point
            if int(row["point"]) != point:
                continue
            if key in points or not row["sha256"]:
                raise ValueError(f"invalid midpoint {key}")
            points[key] = row["sha256"]
    return points


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path)
    parser.add_argument("control", type=Path, help="verified control quality CSV")
    parser.add_argument("candidate", type=Path, help="verified candidate quality CSV")
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    parser.add_argument("--control-tools", default="aq")
    parser.add_argument("--tools", required=True)
    args = parser.parse_args()
    sets = [args.control_tools, args.tools]
    hashes = [midpoints(path) for path in (args.control, args.candidate)]
    if not hashes[0] or hashes[0].keys() != hashes[1].keys() or sets[0] == sets[1]:
        parser.error("need distinct tools and identical midpoint coverage")
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow("mode,clip,point,tools,pair,wall_fps,cpu_s_per_s,rss_mib,p95_ms,p99_ms,sha256".split(","))
    args.test = "screen"
    args.no_bframes = False
    for key in sorted(hashes[0]):
        args.mode, clip, height, point = key
        source = args.directory.resolve() / (clip + ".yuv")
        if source.parent != args.directory.resolve() or source.stat().st_size != height*16//9*height*180:
            raise ValueError(f"invalid source {clip}")
        for pair, order in enumerate([(0, 1), (1, 0), (0, 1)]):
            for side in order:
                args.tools = sets[side]
                row = measure(args, source, height, point, True, pair)
                if row[-1] != hashes[side][key]:
                    raise ValueError(f"unverified stream {args.tools} {key}")
                writer.writerow([*row[:3], args.tools, pair, *row[7:10], *row[11:13], row[-1]])
                sys.stdout.flush()


if __name__ == "__main__":
    main()
