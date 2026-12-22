"""Assemble complete H.264 quality runs and account for every missing measurement."""
import argparse
import csv
from pathlib import Path
import re
import subprocess
import tempfile

import report
import scorecard
import tracks

KEY = ["mode", "clip", "point", "side"]
FAILURE = KEY + ["reason", "rejected_input_pts"]


def failures(log):
    """Extract encoder failures without storing local file names in the archive."""
    lines = log.splitlines()
    for i, line in enumerate(lines):
        if not line.startswith("FAILED_POINT "):
            continue
        _, mode, clip, point, side, pair, *_ = line.split()
        if pair != "0":
            raise ValueError("expected a quality log")
        detail = " ".join(lines[max(0, i-4):i] + [line])
        reason = next((r for r in ("BufferExceeded", "Range") if r in detail), "other")
        ticks = re.search(r"ticks: (\d+)", detail)
        yield dict(mode=mode, clip=clip, point=point, side=side, reason=reason,
                   rejected_input_pts=ticks[1] if ticks else "")


def write(path, fields, table):
    with path.open("w") as file:
        writer = csv.DictWriter(file, fieldnames=fields, lineterminator="\n")
        writer.writeheader()
        writer.writerows(table[k] for k in sorted(table, key=lambda k: (k[:2], int(k[2]), k[3])))


def collect(folder, manifest, modes, controls=None):
    nominal = {(m, c, str(p), s) for m in modes for c, r in manifest.items()
               for p in tracks.ladder(m, int(r["height"])) for s in ("reference", "wmedia")}
    expected = nominal.copy()
    data, errors = [], []
    for split in sorted({r["split"] for r in manifest.values()}):
        for mode in modes:
            base = folder / f"{mode}-{split}"
            rows = list(report.rows(base.with_suffix(".csv")))
            missed = list(failures(base.with_suffix(".log").read_text()))
            if any(r["mode"] != mode or r["clip"] not in manifest or
                   manifest[r["clip"]]["split"] != split or
                   (controls and r["side"] != "wmedia") for r in rows + missed):
                raise ValueError(f"wrong quality record in {base}")
            data.extend(rows)
            errors.extend(missed)
    if controls:
        data.extend(r for r in report.rows(controls) if r["mode"] in modes and r["side"] == "reference")
    # An extension augments the nominal ladder. It can never fill an unreported original point.
    for extra in [folder / "extension.csv", *sorted(folder.glob("extension-*.csv"))]:
        if not extra.is_file():
            continue
        for r in report.rows(extra):
            if (r["mode"] not in modes or r["clip"] not in manifest or int(r["point"]) <= 0
                    or extra.name not in ("extension.csv", f"extension-{manifest[r['clip']]['split']}.csv")
                    or tuple(r[k] for k in KEY) in nominal):
                raise ValueError("unexpected extension")
            expected.update((r["mode"], r["clip"], r["point"], s) for s in ("reference", "wmedia"))
            data.append(r)
    table, failed = report.unique(data, KEY), report.unique(errors, KEY)
    if table.keys() & failed.keys() or (table.keys() | failed.keys()) != expected:
        raise ValueError("missing, failed twice or unexpected operating point")
    for k, row in table.items():
        if row["pair"] != "0" or len(row["sha256"]) != 64 or row["wall_fps"]:
            raise ValueError(f"expected an independently decoded quality row {k}")
    return table, failed


def pin_history(table, results):
    """Use fixed and development controls. Keep fresh x264 for sensitivity."""
    fresh, locked = {}, {}
    for name in ("r14/tier.csv", "r25/live.csv", "r20/recording.csv", "development/quality.csv"):
        for row in report.rows(results / name):
            k = tuple(row[field] for field in KEY)
            if k not in table or (name.startswith("development") and row["side"] == "wmedia"):
                continue
            if row["mode"] in ("live", "recording") and row["side"] == "reference":
                if locked.setdefault(k, row)["sha256"] != row["sha256"]:
                    raise ValueError(f"inconsistent historical control {k}")
                fresh[k] = table[k]
            elif table[k]["sha256"] != row["sha256"]:
                raise ValueError(f"changed deterministic stream {k}")
    table.update(locked)
    return fresh


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("directory", type=Path, help="contains MODE-SPLIT.csv and .log from tracks.py quality")
    parser.add_argument("--mode", action="append", choices=tracks.MODES)
    parser.add_argument("--manifest", type=Path, default=tracks.DEFAULT,
                        help="locked input manifest used for these quality runs")
    parser.add_argument("--validation", action="store_true", help="validation only, default regression plus dev")
    parser.add_argument("--bd", type=Path, default=Path("target/release/examples/track_bd"))
    control = parser.add_mutually_exclusive_group()
    control.add_argument("--pin-history", action="store_true", help="mac-v1 development and regression baseline")
    control.add_argument("--controls", type=Path, help="quality.csv for --side candidate runs")
    args = parser.parse_args(argv)
    if args.validation and args.pin_history:
        parser.error("validation requires new controls")
    if args.pin_history and args.manifest.resolve() != tracks.DEFAULT.resolve():
        parser.error("historical controls apply only to the original manifest")
    splits = ("validation",) if args.validation else ("regression", "dev")
    manifest = scorecard.inputs(splits, args.manifest)
    if not manifest:
        parser.error("no clips in the selected splits")
    folder = args.directory
    table, failed = collect(folder, manifest, args.mode or ("zero", "live"), args.controls)
    formats = {"execution" in r for r in table.values()}
    if len(formats) > 1 or (True in formats and args.pin_history):
        parser.error("cannot mix automatic and historical rows, replay archives with --execution fixed4")
    if True in formats:
        for row in table.values():
            tracks.execution_policy(row, tracks.rate(manifest[row["clip"]]["fps"]))

    def curves(path, output):
        with (folder / output).open("w") as out:
            subprocess.run([args.bd, "--full-precision", path], stdout=out, check=True)

    if args.pin_history:
        fresh = pin_history(table, Path(__file__).resolve().parents[1] / "results")
        write(folder / "fresh-x264.csv", tracks.HEADER, fresh)
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "fresh.csv"
            write(path, tracks.HEADER, {**table, **fresh})
            curves(path, "fresh-curves.csv")
    write(folder / "quality.csv", tracks.AUDITED_HEADER if True in formats else tracks.HEADER, table)
    write(folder / "failures.csv", FAILURE, failed)
    curves(folder / "quality.csv", "curves.csv")
    print(len(table), "verified rows,", len(failed), "recorded failures")


if __name__ == "__main__":
    main()
