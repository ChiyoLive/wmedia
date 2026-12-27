"""Measure the CPU converter against the portable kernels on generated patterns."""
import argparse
from functools import partial

import _common  # noqa: F401
import cpu_load
import driver
import process
import records

RESULTS = records.BENCH / "research/video/scale/results.csv"
CASES = ("rgba-i420", "nv12-rgba", "i420-nv12", "nv12-i420")
UNITS = dict(fps="1/s", setup_us="us", setup_allocations="count", workspace="bytes",
             allocations="count", frame_us="us", layout_width="pairs")
RECORDS = records.Records("backend", ("backend", "version", "case", "frames"), ("case", "frames"), UNITS)


def trial(binary, case, frames, backend):
    values = process.values(records.output(binary, case, backend, str(frames)))
    if values.keys() != UNITS.keys() or float(values["fps"]) <= 0 or int(values["allocations"]):
        raise ValueError("invalid CPU scale measurements")
    return {k: float(v) for k, v in values.items()}


def table(rows):
    lines = ["case backend setup_us setup_allocations workspace_bytes frame_us fps allocations layout_width"]
    for key, pair in RECORDS.points(rows).items():
        for backend, values in zip(("wmedia", "scalar"), pair, strict=True):
            lines.append(f"{RECORDS.names(key)['case']} {backend} " + " ".join(
                f"{values[k]:.6g}" for k in ("setup_us", "setup_allocations", "workspace",
                                            "frame_us", "fps", "allocations", "layout_width")))
    return "\n".join(lines)


def measure(args):
    if args.frames <= 0:
        raise ValueError("--frames must be positive")
    if args.action == "report":
        return RECORDS.report(args.results, args.machine, lambda r: not args.input or r["case"] in args.input,
                              table, lambda r: r["case"], limit="more than 5% slower relative to scalar")
    if args.action == "check":
        for case in args.input:
            trial(args.bin, case, 1, "wmedia")
            print(case, "matches scalar, no allocations after warmup")
        return True
    version = records.versions(args, ffmpeg=False)
    version["scalar"] = version[records.OURS]
    cpu = cpu_load.host()
    rows = []
    for case in args.input:
        sides = {name: partial(trial, args.bin, case, args.frames, name) for name in ("wmedia", "scalar")}
        results = cpu_load.alone(cpu, partial(records.alternate, sides, args.rounds))
        for backend, runs in results.items():
            rows.extend(RECORDS.rows(args, version, records.middle(runs), protocol="scale/v1/generated-1080p",
                                     backend=backend, case=case, frames=str(args.frames)))
    print(table(rows))
    if args.save:
        RECORDS.append(args.results, rows)
    return True


def main(argv, prog, _):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser)
    parser.set_defaults(bin=process.binary("examples/scale_cpu"))
    parser.add_argument("--frames", type=int, default=30, help="frames per timed round")
    parser.epilog = "Repeat --input with one or more of " + ", ".join(CASES)
    def selected(args):
        if set(args.input or ()) - set(CASES):
            raise ValueError("unknown scale operation")
        return measure(args)
    driver.run(parser, RESULTS, selected, argv)
