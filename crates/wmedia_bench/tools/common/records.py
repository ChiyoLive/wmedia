"""Results that grow over time: one metric per row, always next to a reference on the same machine."""
from collections import defaultdict
import csv
from datetime import date
from statistics import median
import subprocess

import process
from corpus_manifest import DEFAULT

BENCH = DEFAULT.parents[1]
# Raise the number when a metric changes its meaning.
SCHEMA = "1"
HEAD = ("schema", "date", "commit", "machine")
TAIL = ("rounds", "metric", "value", "unit")
RECORD = ("date", "commit")
OURS = "wmedia"
SLOWER = 0.95


def output(*cmd):
    return subprocess.run(cmd, check=True, capture_output=True, text=True, cwd=BENCH).stdout


def versions(save):
    """What is compared. A record must name the commit that was measured."""
    # A record that was just saved changes nothing that is measured.
    changed = bool(output("git", "status", "--porcelain", "--untracked-files=no", "--", ":/",
                          ":(top,exclude)*/results.csv").strip())
    if save and changed:
        raise ValueError("commit first, so that the record names what was measured")
    return {OURS: output("git", "rev-parse", "--short=10", "HEAD").strip() + ("-dirty" if changed else ""),
            "ffmpeg": output("ffmpeg", "-version").split()[2]}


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
    `free` are the columns of the key in which the reference may differ.
    `speed` is the metric that tells how fast it is.
    """

    def __init__(self, side, fields, key, units, free=(), speed="fps"):
        self.side, self.units = side, units
        self.fields = [*HEAD, *fields, *TAIL]
        self.key = ("machine", *key)
        self.free, self.speed = free, speed

    def rows(self, args, version, values, **about):
        """The rows of one side of a point."""
        base = {"schema": SCHEMA, "date": date.today().isoformat(), "commit": version[OURS],
                "machine": process.machine(), "rounds": str(args.rounds), **about}
        base["version"] = version[base[self.side]]
        return [{**base, "metric": metric, "value": f"{value:.4g}", "unit": self.units[metric]}
                for metric, value in values.items()]

    def append(self, path, rows):
        new = not path.exists()
        if not new:
            self.read(path)
        path.parent.mkdir(parents=True, exist_ok=True)
        with path.open("a", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, self.fields, lineterminator="\n")
            if new:
                writer.writeheader()
            writer.writerows(rows)

    def read(self, path):
        with path.open(newline="", encoding="utf-8") as file:
            reader = csv.DictReader(file)
            if reader.fieldnames != self.fields:
                raise ValueError(f"{path}: unexpected columns")
            rows = list(reader)
        if any(row["schema"] != SCHEMA for row in rows):
            raise ValueError(f"{path}: rows of another schema")
        return rows

    def points(self, rows):
        """Our values and those of the reference for each point of one record."""
        ours, other = defaultdict(dict), defaultdict(dict)
        for row in rows:
            shared = tuple(row[k] for k in self.key if k not in self.free)
            if row[self.side] == OURS:
                ours[tuple(row[k] for k in self.key), shared][row["metric"]] = float(row["value"])
            else:
                other[shared][row["metric"]] = float(row["value"])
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
        for row in self.read(path):
            if row["machine"] == (machine or process.machine()) and wanted(row):
                records[tuple(row[k] for k in RECORD)].append(row)
        if not records:
            raise ValueError("no records of this machine")
        # The file only grows at its end.
        *earlier, last = records
        print(f"{last[0]}, {last[1]}\n\n{table(records[last])}")
        # A record can lack some points, so each has its own predecessor.
        before = {key: (record[1], sides) for record in earlier for key, sides in self.points(records[record]).items()}
        after = self.points(records[last])
        worse = sorted((changes or self.slower)(before, after, describe))
        print(f"\n{len(after.keys() & before.keys())} of {len(after)} points have an earlier record. {len(worse)} are "
              f"{limit}.")
        print("\n".join(worse))
        return not worse
