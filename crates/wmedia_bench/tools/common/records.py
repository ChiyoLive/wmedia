"""Results that grow over time: one metric per row, always next to a reference on the same machine."""
from collections import defaultdict
import csv
import hashlib
from datetime import datetime, timezone
from math import isfinite
from pathlib import Path
import platform
import shutil
from statistics import median
import subprocess
import sys

import corpus
import process
from corpus_manifest import DEFAULT

BENCH = DEFAULT.parents[1]
# Raise the number when a metric changes its meaning.
SCHEMA = "2"
HEAD = ("schema", "date", "commit", "machine")
CONTEXT = ("run_id", "platform", "build", "binary_sha256", "ffmpeg", "ffmpeg_sha256", "protocol")
# The candidate binary should change between revisions. Keep its digest as
# evidence, but do not require identical code when looking for regressions.
MATCH = ("schema", "platform", "build", "ffmpeg", "ffmpeg_sha256", "protocol", "rounds")
TAIL = ("rounds", "metric", "value", "unit")
OURS = "wmedia"
SLOWER = 0.95


def output(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, cwd=BENCH).stdout


def record(row):
    return row["date"], row["commit"], row.get("run_id", "")


def context(row):
    return tuple(row.get(k, "") for k in MATCH)


def history(path, action):
    """Read archived results in place. Never mix them with new measurements."""
    latest = path.with_name("history.csv")
    if action == "report" and not latest.exists() and path.exists():
        print(f"Reading archived records from {path}", file=sys.stderr)
        return path
    return latest


def build_info(binary):
    return output(str(Path(binary).resolve()), "build-info").strip()


def versions(args, *, ffmpeg=True):
    """What is compared. A record must name the commit that was measured."""
    # A record that was just saved changes nothing that is measured.
    changed = bool(output("git", "status", "--porcelain", "--untracked-files=normal", "--", ":/",
                          ":(top,exclude)crates/wmedia_bench/research/**/history.csv").strip())
    if args.save and changed:
        raise ValueError("commit first, so that the record names what was measured")
    host = hashlib.sha256(platform.node().encode()).hexdigest()[:16]
    version = {OURS: output("git", "rev-parse", "HEAD").strip() + ("-dirty" if changed else ""),
               "run_id": datetime.now(timezone.utc).isoformat(timespec="microseconds"),
               "platform": f"{platform.system()} {platform.release()} {platform.machine()} cpus={process.available_cpus()} host={host}",
               "build": build_info(args.bin), "binary_sha256": corpus.digest(args.bin),
               "ffmpeg": "unused", "ffmpeg_sha256": "unused"}
    if not ffmpeg:
        return version
    scorer = Path(shutil.which("ffmpeg") or "ffmpeg").resolve()
    name = getattr(args, "ffmpeg_encoder", "ffmpeg")
    encoder = Path(shutil.which(name) or name).resolve()
    version.update(ffmpeg=output(encoder, "-version").split()[2], ffmpeg_sha256=corpus.digest(encoder))
    if scorer != encoder:
        version["ffmpeg"] += f" scorer={output(scorer, '-version').split()[2]}@{corpus.digest(scorer)}"
    return version


def alternate(sides, rounds):
    """Run all sides in turn, every second round backwards. Return the runs of each side."""
    runs = {name: [] for name in sides}
    for n in range(rounds):
        for name in list(sides)[::-1] if n % 2 else sides:
            runs[name].append(sides[name]())
    return runs


def middle(runs):
    """The median of each metric. Neither side may profit from one lucky run."""
    return {metric: median(run[metric] for run in runs) for metric in runs[0]}


def difference(short, long, frames, once=(), speed="fps"):
    """Values for the pictures that the longer run has more. `frames` are the pictures of both.

    Opening a codec on a GPU takes as long as many pictures, and the two
    programs start their clocks at different points. The difference of two
    runs has neither. The metrics in `once` belong to the start. Sound counts
    in seconds instead of pictures, and `speed` is the name of its metric.
    """
    n, m = frames
    seconds = (m / long[speed] - n / short[speed]) / (m - n)
    cpu = (m * long["cpu"] - n * short["cpu"]) / (m - n)
    if min(seconds, cpu) <= 0:
        raise ValueError(f"the longer run took less time ({seconds:.2g} s) or CPU time ({cpu:.2g} ms) per picture")
    return long | {k: v for k, v in short.items() if k in once} | {speed: 1 / seconds, "cpu": cpu}


class Records:
    """The table of one kind of codec.

    `side` is the column that tells who worked, `fields` are the columns
    between the machine and the rounds, and `key` those that make a point.
    `free` are the columns of the key in which the reference may differ and
    `added` the fields that archived results lack.
    `speed` is the metric that tells how fast it is.
    """

    def __init__(self, side, fields, key, units, free=(), speed="fps", added=()):
        self.side, self.units = side, units
        self.archive = [*HEAD, *(field for field in fields if field not in added), *TAIL]
        self.fields = [*HEAD, *CONTEXT, *fields, *TAIL]
        self.key = ("machine", *MATCH, *key)
        self.free, self.speed = free, speed

    def rows(self, args, version, values, *, protocol, **about):
        """The rows of one side of a point."""
        base = {"schema": SCHEMA, "date": version["run_id"][:10], "commit": version[OURS],
                **{k: version[k] for k in CONTEXT if k != "protocol"}, "protocol": protocol,
                "machine": process.machine(), "rounds": str(args.rounds), **about}
        base["version"] = version[base[self.side]]
        if not all(isfinite(value) for value in values.values()):
            raise ValueError("non-finite metric")
        return [{**base, "metric": metric, "value": f"{value:.16g}", "unit": self.units[metric]}
                for metric, value in values.items()]

    def append(self, path, rows):
        new = not path.exists()
        if not new:
            with path.open(newline="", encoding="utf-8") as file:
                reader = csv.DictReader(file)
                if reader.fieldnames != self.fields:
                    raise ValueError(f"{path}: archive is read-only, choose a new history file")
                if next(reader, {"schema": SCHEMA})["schema"] != SCHEMA:
                    raise ValueError(f"{path}: rows of another schema")
        if any(row["schema"] != SCHEMA or not all(row.get(k) for k in CONTEXT) for row in rows):
            raise ValueError("can only save complete measurements of the current schema")
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, self.fields, lineterminator="\n")
            if new:
                writer.writeheader()
            writer.writerows(rows)

    def read(self, path):
        if isinstance(path, tuple):
            # GCP puts one run in each directory. Never edit or concatenate the originals.
            combined, seen = [], set()
            for part in path:
                rows = self.read(part)
                runs = {record(row) for row in rows}
                if seen.intersection(runs):
                    raise ValueError(f"{part}: overlapping runs in the requested histories")
                seen.update(runs)
                combined.extend(rows)
            if len({row["schema"] for row in combined}) > 1:
                raise ValueError("report archived and current histories separately")
            return sorted(combined, key=lambda r: (r["date"], r.get("run_id", "")))
        with path.open(newline="", encoding="utf-8") as file:
            reader = csv.DictReader(file)
            if reader.fieldnames not in (self.archive, self.fields):
                raise ValueError(f"{path}: unexpected columns")
            schema = "1" if reader.fieldnames == self.archive else SCHEMA
            rows = list(reader)
        if any(row["schema"] != schema for row in rows):
            raise ValueError(f"{path}: rows of another schema")
        if any(None in row or None in row.values() or
               (schema == SCHEMA and not all(row[k] for k in CONTEXT)) for row in rows):
            raise ValueError(f"{path}: incomplete measurement")
        for index, row in enumerate(rows, start=2):
            metric = row["metric"]
            if self.units.get(metric) != row["unit"]:
                raise ValueError(f"{path}:{index}: unexpected metric or unit for {metric}")
            value = float(row["value"])
            if not isfinite(value) or (metric == self.speed and value <= 0):
                raise ValueError(f"{path}:{index}: invalid {metric} measurement")
        return rows

    def points(self, rows):
        """Our values and those of the reference for each point of one record."""
        ours, other = defaultdict(dict), defaultdict(dict)
        for row in rows:
            if row.get("protocol", "").split("/")[1:2] == ["both"]:
                raise ValueError("a dual run must be compared against both references")
            shared = tuple(row.get(k, "") for k in self.key if k not in self.free)
            if row[self.side] == OURS:
                ours[tuple(row.get(k, "") for k in self.key), shared][row["metric"]] = float(row["value"])
            else:
                other[shared][row["metric"]] = float(row["value"])
        if any(shared not in other for _, shared in ours):
            raise ValueError("missing matching reference record")
        return {key: (values, other[shared]) for (key, shared), values in ours.items()}

    def names(self, key):
        return dict(zip(self.key, key, strict=True))

    def slower(self, before, after, describe):
        """Points whose speed relative to the reference fell by more than the limit."""
        for key in after.keys() & before.keys():
            commit, old = before[key]
            a, b = (ours[self.speed] / other[self.speed] for ours, other in (old, after[key]))
            if b < a * SLOWER:
                yield f"{describe(self.names(key))} fell from {a:.0%} at {commit} to {b:.0%}"

    def report(self, path, machine, wanted, table, describe, changes=None,
               limit=f"more than {1 - SLOWER:.0%} slower relative to FFmpeg"):
        """Print the last record. Return whether no point became worse.

        `changes` replaces the comparison of the speed. `limit` says in words what it looks for.
        """
        records = defaultdict(list)
        machine = machine or process.machine()
        for row in self.read(path):
            if row["machine"] == machine and wanted(row):
                records[record(row)].append(row)
        # A shared GPU reference may also occur in runs without the requested backend.
        records = {run: rows for run, rows in records.items() if any(r[self.side] == OURS for r in rows)}
        if not records:
            raise ValueError("no matching records on this machine")
        *earlier, last = records
        print(f"{last[0]}, {last[1]}\n\n{table(records[last])}")
        # A record can lack some points, so each has its own predecessor.
        before = {key: (run[1], sides) for run in earlier for key, sides in self.points(records[run]).items()}
        after = self.points(records[last])
        worse = sorted((changes or self.slower)(before, after, describe))
        print(f"\n{len(after.keys() & before.keys())} of {len(after)} points have an earlier record. {len(worse)} are "
              f"{limit}.")
        print("\n".join(worse))
        return not worse
