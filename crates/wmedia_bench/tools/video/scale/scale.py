"""Measure CPU conversion against the portable SIMD base or a pinned native libyuv."""
import argparse
import re
import tomllib
from collections import defaultdict
from functools import partial
from math import isfinite
from pathlib import Path

import _common  # noqa: F401
import cpu_load
import driver
import dual
import process
import records
import references

RESULTS = records.BENCH / "research/video/scale/results.csv"
CANDIDATES = {"rgba-i420": "yuv", "i420-half": "pic-scale", "nv12-rgba": "pic-scale+yuv"}
CASES = (*CANDIDATES, "i420-nv12", "nv12-i420")
UNITS = dict(fps="1/s", setup_us="us", setup_allocations="count", workspace="bytes",
             allocations="count", frame_us="us", layout_width="pairs", max_error="codes",
             changed="bytes", mae="codes")
ERRORS = {"changed", "max_error", "mae"}
TIMING = {"fps", "frame_us"}
SCALAR = "scale/v1/generated-1080p"
PORTABLE = "scale/v3/portable/generated-1080p"


def reference_of(protocol):
    if protocol == SCALAR:
        return "scalar"
    if protocol == PORTABLE:
        return "portable"
    if re.fullmatch(r"scale/v[23]/libyuv@[0-9a-f]{64}(/candidates/[^/]+)?", protocol):
        return "libyuv"
    raise ValueError("unknown scale protocol")


def expected(case, backend):
    if backend == "libyuv":
        return TIMING | ERRORS
    if backend == CANDIDATES.get(case):
        return UNITS.keys() - {"layout_width"}
    return UNITS.keys()


def trial(binary, case, frames, backend, native, *, patch=False):
    name = "candidate" if backend == CANDIDATES.get(case) else backend
    args = [native] if name == "libyuv" else []
    if patch:
        args.append("--patch")
    result = process.values(records.output(binary, case, name, str(frames), *args))
    values = {k: float(v) for k, v in result.items()}
    if (values.keys() != expected(case, backend) or any(not isfinite(v) or v < 0 for v in values.values())
            or min(values[k] for k in TIMING) <= 0 or values["max_error"] > 255):
        raise ValueError(f"invalid CPU scale measurements: {result}")
    if backend in ("wmedia", "portable") and (values["allocations"] or values["changed"]):
        raise ValueError("wmedia allocation or portable mismatch")
    if case not in CANDIDATES and values["changed"]:
        raise ValueError("layout mismatch")
    if case == "rgba-i420" and values["max_error"] > 1:
        raise ValueError("unexpected BT.709 conversion error")
    if case == "i420-half" and backend == "libyuv" and values["max_error"] > 1:
        raise ValueError("unexpected half-scale error")
    return values


class ScaleRecords(records.Records):
    def points(self, rows):
        # Keep the industry control separate from the candidate in the same rotation.
        groups = defaultdict(lambda: defaultdict(dict))
        for row in rows:
            values = groups[tuple(row[k] for k in self.key[:-1])][row["backend"]]
            if row["metric"] in values:
                raise ValueError("duplicate scale metric")
            values[row["metric"]] = float(row["value"])
        points = {}
        for key, sides in groups.items():
            point = self.names((*key, ""))
            case, protocol = point["case"], point["protocol"]
            reference = reference_of(protocol)
            legacy = reference == "scalar"
            names = ["wmedia"]
            if "/candidates/" in protocol and case in CANDIDATES:
                names.append(CANDIDATES[case])
            if sides.keys() != {reference, *names}:
                raise ValueError("missing or unexpected scale backend")
            for name, values in sides.items():
                fields = expected(case, name)
                if values.keys() != fields and not (legacy and values.keys() == fields - ERRORS):
                    raise ValueError("incomplete scale metrics")
            for name in names:
                points[(*key, name)] = sides[name], sides[reference]
        return points


RECORDS = ScaleRecords("backend", ("backend", "version", "case", "frames"), ("case", "frames", "backend"), UNITS)


def status(case, sample, control):
    if case == "nv12-rgba" or max(sample["max_error"], control["max_error"]) > 1:
        return "different-filter"
    if sample["allocations"]:
        return "allocations"
    return ">=90%" if sample["fps"] >= dual.TARGET * control["fps"] else "<90%"


def table(rows):
    lines = ["case backend frame_us fps ratio max_error mae changed allocations workspace_B "
             "setup_us setup_allocations layout_width speed"]
    for key, (values, control) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        ref = reference_of(point["protocol"])
        for name, sample in [(point["backend"], values), (ref, control)]:
            if name == ref and point["backend"] != "wmedia":
                continue
            fields = ("frame_us", "fps", "ratio", "max_error", "mae", "changed", "allocations",
                      "workspace", "setup_us", "setup_allocations", "layout_width")
            data = sample | {"ratio": sample["fps"] / control["fps"]}
            label = status(point["case"], values, control) if name != ref and ref == "libyuv" else "-"
            lines.append(f"{point['case']} {name} " + " ".join(
                f"{data[k]:.6g}" if k in data else "-" for k in fields) + " " + label)
    return "\n".join(lines)


def measure(args):
    if args.frames <= 0:
        raise ValueError("--frames must be positive")
    if args.reference == "scalar" and args.action != "report":
        raise ValueError("scalar is for historical reports only. Use --reference portable")
    if args.reference != "libyuv" and (args.candidates or args.require_target):
        raise ValueError("--candidates and --require-target need --reference libyuv")
    if args.csv and (args.action != "speed" or args.csv.exists() or args.csv.resolve() == args.results.resolve()):
        raise ValueError("use a new --csv path separate from history for speed")
    if args.require_target and args.action != "speed":
        raise ValueError("--require-target requires speed")
    if args.action == "report":
        def wanted(row):
            protocol = row["protocol"]
            return ((not args.input or row["case"] in args.input)
                    and reference_of(protocol) == args.reference
                    and ("/candidates/" in protocol) == args.candidates)
        return RECORDS.report(args.results, args.machine, wanted, table,
                              lambda r: f"{r['case']} {r['backend']}",
                              limit=f"more than 5% slower relative to {args.reference}")
    if args.candidates and args.action == "speed" and args.rounds % 3:
        raise ValueError("use complete three-way rotations")
    native = None
    protocol = PORTABLE
    version = records.versions(args, ffmpeg=False) if args.action == "speed" else {}
    if args.reference == "libyuv":
        native, identity, _ = references.resolve("libyuv")
        version["libyuv"] = references.PINS["libyuv"].version
        protocol = f"scale/v3/libyuv@{identity}"
        if args.candidates:
            deps = tomllib.loads((records.BENCH / "Cargo.toml").read_text())["dependencies"]
            yuv, pic = (deps[k]["version"].removeprefix("=") for k in ("yuv", "pic-scale"))
            protocol += f"/candidates/yuv-{yuv}+pic-scale-{pic}"
            version.update({"yuv": yuv, "pic-scale": pic, "pic-scale+yuv": f"{pic}+{yuv}"})
    elif version:
        version["portable"] = version["wmedia"]
    mismatches = 0
    if args.candidates and "rgba-i420" in args.input:
        mismatches = int(process.values(records.output(args.bin, "probe-stride"))["stride_mismatches"])
        print(f"yuv full vs minimal stride: {mismatches}/4 mismatched shapes")
    rows = []
    for case in args.input:
        names = ["wmedia", args.reference]
        if args.candidates and case in CANDIDATES:
            names.append(CANDIDATES[case])
        if case == "nv12-rgba":
            for name in names:
                trial(args.bin, case, 1, name, native, patch=True)
        if args.action == "check":
            for name in names:
                v = trial(args.bin, case, 1, name, native)
                control = "wmedia" if name == "portable" else "portable"
                print(case, name, "vs", control, {k: v[k] for k in sorted(ERRORS | {"allocations"}) if k in v})
            continue
        sides = {name: partial(trial, args.bin, case, args.frames, name, native) for name in names}
        results = cpu_load.alone(cpu_load.host(), partial(dual.trials, sides, args.rounds))
        for backend, runs in results.items():
            for metric in ERRORS | {"allocations"}:
                if len({run.get(metric) for run in runs}) != 1:
                    raise ValueError(f"unstable {case} {backend} {metric}")
            rows.extend(RECORDS.rows(args, version, records.middle(runs), protocol=protocol,
                                     backend=backend, case=case, frames=str(args.frames)))
    if args.action == "check":
        return True
    print(table(rows))
    if args.save:
        RECORDS.append(args.results, rows)
    if args.csv:
        RECORDS.append(args.csv, rows)
    if not args.require_target:
        return True
    return not mismatches and all(status(RECORDS.names(k)["case"], a, b) == ">=90%"
                                  for k, (a, b) in RECORDS.points(rows).items())


def main(argv, prog, _):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser)
    parser.set_defaults(bin=process.binary("examples/scale_cpu"))
    parser.add_argument("--frames", type=int, default=30, help="frames per timed round")
    parser.add_argument("--reference", choices=("portable", "libyuv", "scalar"), default="portable",
                        help="scalar is only available for historical reports")
    parser.add_argument("--candidates", action="store_true", help="include experimental Rust backends")
    parser.add_argument("--require-target", action="store_true", help="reject incompatible cases and require 90%% speed")
    parser.add_argument("--csv", type=Path, help="write a new local speed CSV")
    parser.epilog = "Repeat --input with one or more of " + ", ".join(CASES)

    def selected(args):
        if set(args.input or ()) - set(CASES):
            raise ValueError("unknown scale operation")
        return measure(args)
    driver.run(parser, RESULTS, selected, argv)
