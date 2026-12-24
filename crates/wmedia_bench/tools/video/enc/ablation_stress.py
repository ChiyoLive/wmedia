"""Live low-credit diagnostic on the existing regression and development sources."""
import argparse
from contextlib import redirect_stderr
import csv
from io import StringIO
from pathlib import Path
import re
import subprocess
import sys

import ablate
import tracks

FIELDS = ("mode", "clip", "point", "variant", "status", "rejected_input_pts",
          "kbps", "psnr", "ssim", "vmaf", "sha256")


def observe(cfg, source, point, variant):
    path, w, h, fps, frames = source
    log = StringIO()
    head = ["live", path.stem, point, variant]
    try:
        with redirect_stderr(log):
            values = tracks.measure(cfg, path.resolve(), h, point, True, 0, width=w, fps=fps, frames=frames)
    except subprocess.CalledProcessError:
        if "BufferExceeded" not in log.getvalue():
            print(log.getvalue(), file=sys.stderr)
            raise
        tick = re.search(r"ticks: (\d+)", log.getvalue())
        return [*head, "BufferExceeded", tick[1] if tick else "", *([""] * 5)]
    row = dict(zip(tracks.HEADER, values, strict=True))
    return [*head, "verified", "", *(row[k] for k in FIELDS[6:])]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--encoder", type=Path, default=Path("target/release/wmedia_bench"))
    args = parser.parse_args()
    configs = {"mac-v1": ablate.config("live", args.encoder, []),
               "VBV_SKIP": ablate.config("live", args.encoder, ["VBV_SKIP"])}
    for cfg in configs.values():
        cfg.test = "quality"
    out = csv.writer(sys.stdout, lineterminator="\n")
    out.writerow(FIELDS)
    for split in ("regression", "dev"):
        for source in tracks.locked_inputs(split, tracks.corpus.cache_root()):
            point = tracks.ladder("live", source[2])[0] // 2
            for name, cfg in configs.items():
                row = observe(cfg, source, point, name)
                out.writerow(round(v, 6) if isinstance(v, float) else v for v in row)
                sys.stdout.flush()


if __name__ == "__main__":
    main()
