"""Reconstruct per-clip BD-rates for mac-v1 screens using the original control rows."""
import argparse
from collections import defaultdict
import csv
from pathlib import Path
import subprocess
import sys
import tempfile

import ablate
import report
import scorecard
import tracks


def comparisons(quality, screens):
    """Preserve every rate, including range extensions and failed encodes."""
    manifest = scorecard.inputs(("regression", "dev"))
    reference = defaultdict(dict)
    verified = {}
    for r in quality:
        m, c, p = r["mode"], r["clip"], int(r["point"])
        if c not in manifest or m not in ablate.JOINT:
            raise ValueError("unexpected input")
        if r["side"] == "reference":
            reference[m, c][p] = r
        elif r["side"] == "wmedia":
            verified[c, r["sha256"]] = tuple(float(r[k]) for k in ("kbps", *ablate.MEASURES))

    cases = report.unique(screens, ["mode", "variant", "clip", "point"])
    fields = ("kbps", *ablate.MEASURES)
    for probe in cases.values():
        if probe["status"] == "decoded":
            key = probe["clip"], probe["sha256"]
            scores = tuple(float(probe[k]) for k in fields)
            if verified.setdefault(key, scores) != scores:
                raise ValueError("inconsistent scores for the same stream")
    for m in sorted({k[0] for k in cases}):
        for variant in ablate.variants(m):
            for clip, meta in manifest.items():
                if not set(tracks.ladder(m, int(meta["height"]))) <= reference[m, clip].keys():
                    raise ValueError(f"missing controls for {m} {clip}")
                for p, base in reference[m, clip].items():
                    row = dict(base, clip=f"{variant}/{clip}")
                    yield row
                    probe = cases.pop((m, variant, clip, str(p)))
                    if probe["status"] in ("BufferExceeded", "Range") and not probe["sha256"]:
                        continue
                    key = clip, probe["sha256"]
                    scores = tuple(float(probe[k]) for k in fields)
                    if len(key[1]) != 64 or probe["status"] not in ("decoded", "reused"):
                        raise ValueError("unknown screen result")
                    if verified.get(key) != scores:
                        raise ValueError("inconsistent scores for the same stream")
                    yield dict(row, side="wmedia", **{k: probe[k] for k in (*fields, "sha256")})
    if cases:
        raise ValueError("unexpected extra screens")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("quality", type=Path)
    parser.add_argument("screens", type=Path)
    parser.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    args = parser.parse_args()
    screens = list(report.rows(args.screens))
    incomplete = {(r["mode"], r["variant"], r["clip"]) for r in screens if not r["sha256"]}
    with tempfile.TemporaryDirectory() as temp:
        table = Path(temp) / "quality.csv"
        with table.open("w") as file:
            writer = csv.DictWriter(file, fieldnames=tracks.HEADER, lineterminator="\n")
            writer.writeheader()
            writer.writerows(comparisons(report.rows(args.quality), screens))
        bd = subprocess.check_output([args.bd, "--full-precision", table], text=True)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(["mode", "variant", "clip", *scorecard.METRICS])
    for r in csv.DictReader(bd.splitlines()):
        key = (r["mode"], *r["clip"].split("/"))
        # Even with four valid samples, a failed fifth point cannot pass.
        writer.writerow([*key, *("n/a" if key in incomplete else r[k] for k in scorecard.METRICS)])


if __name__ == "__main__":
    main()
