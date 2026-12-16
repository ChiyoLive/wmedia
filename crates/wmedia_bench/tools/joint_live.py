"""GTE-6 Live factorial. Use the same source, motion policy and VBV for all arms."""
import argparse
import csv
from math import isfinite
import os
from pathlib import Path
from statistics import fmean, median
import subprocess
import tempfile
from unittest.mock import patch

from corpus import digest
from gte import CLIPS, ROOT, inputs
from gte_report import ARCHIVE, check, group, read, save, verify_table
from seed_live import FIELDS
import tracks

RESULTS = ARCHIVE.parent / "joint"
ARMS = ("C", "Q", "S", "QS", "D", "QD", "SD", "QSD")
GRID = (2000000, 4000000, 8000000, 16000000)
CONTROL = ROOT / "target/gte6/control"
TRIAL = ROOT / "target/release/wmedia_bench"
BD = ROOT / "target/release/examples/track_bd"
METRICS = ("psnr", "ssim", "vmaf")
TIMING = ("wall_fps", "encode_fps", "cpu_s_per_s", "rss_mib", "p95_ms", "p99_ms")
QUALITY = ["policy", "clip", "point", "kbps", "b_frames", "b_bits", "b_mean_qp",
           "psnr", "ssim", "vmaf", "sha256", "recon_sha256", "error"]


def points(name):
    # Additional EXVS observation for diagnosis only. Never replace a failed point.
    return (*GRID, 6000000) if name == "exvs" else GRID


def tuning(arm):
    switches = {"Q": ("B_QP", "6,6,0"), "S": ("STRUCTURAL_RDO", "16"),
                "D": ("B_DIRECTION_RDO", "1")}
    return {"WMEDIA_BENCH_" + k: v for flag, (k, v) in switches.items() if flag in arm}


def config(test, arm):
    return argparse.Namespace(mode="live", tools="aq-tree-b-rdo-angles", test=test,
                              encoder=TRIAL if "D" in arm else CONTROL, no_bframes=False, flat_b=False)


def quality(arm, source, point, fps, frames, cache):
    cmd = tracks.command(config("quality", arm), source, 1080, point, True, width=1920, fps=fps,
                         frames=frames)
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        run = subprocess.run(list(map(str, cmd)), cwd=cwd, env=dict(os.environ, **tuning(arm)),
                             stderr=subprocess.PIPE, text=True)
        if run.returncode == 1 and run.stderr.strip().endswith("Error: BufferExceeded"):
            return [arm, source.stem, point, *([""] * (len(QUALITY)-4)), "BufferExceeded"]
        check(run.returncode == 0, run.stderr)
        rows = read(cwd / "latency.csv")
        stream = cwd / "stream.264"
        size = stream.stat().st_size
        check(len(rows) == frames and sum(int(r["packet_bytes"]) for r in rows) == size, cmd)
        check(max(int(r["in_flight"]) for r in rows) == 11, cmd)
        tracks.check_live_budget(rows, point, fps)
        # With a single disposable B, its display index precedes its decode index.
        b = [r for r in rows if int(r["pts"]) < int(r["frame"])]
        key = digest(stream), digest(cwd / "recon.yuv")
        if key not in cache:
            cache[key] = tracks.verify(cwd, source, 1920, 1080, fps, True)
        return [arm, source.stem, point, size*8*fps/(frames*1000), len(b),
                sum(int(r["packet_bytes"])*8 for r in b),
                fmean(int(r["slice_qp"]) for r in b) if b else "", *cache[key], *key, ""]


def curves(path):
    check(CONTROL.is_file() and TRIAL.is_file() and digest(CONTROL) != digest(TRIAL),
          "build the frozen control and the patched trial first")
    check(b"WMEDIA_BENCH_B_DIRECTION_RDO" in TRIAL.read_bytes(), "missing trial switch")
    check(not any(k.startswith("WMEDIA_BENCH_") for k in os.environ), "unexpected tuning")
    with path.open("x", newline="") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(QUALITY)
        for name, row, source in inputs():
            cache = {}
            for point in points(name):
                for arm in ARMS:
                    print(name, point, arm, flush=True)
                    writer.writerow(quality(arm, source, point, int(row["fps"]),
                                            int(row["frame_count"]), cache))
                    f.flush()


def orders(n):
    # Reverse each order so every arm precedes the control once and follows it once.
    start = 2*n
    order = ARMS[start:] + ARMS[:start]
    return order, order[::-1]


def screen(path, quality_rows):
    check(not any(k.startswith("WMEDIA_BENCH_") for k in os.environ), "unexpected tuning")
    with path.open("x", newline="") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(FIELDS)
        for n, (name, row, source) in enumerate(inputs()):
            for pair, order in enumerate(orders(n)):
                for arm in order:
                    with patch.dict(os.environ, tuning(arm)):
                        data = tracks.measure(config("screen", arm), source, 1080, 8000000,
                                              True, pair, fps=int(row["fps"]),
                                              frames=int(row["frame_count"]))
                    check(data[-1] == quality_rows[name, arm, 8000000]["sha256"], (name, arm))
                    writer.writerow(["screen", arm, *data])
                    f.flush()


def verified(rows):
    controls = {r["clip"]: r for r in read(ARCHIVE / "runs.csv")}
    index, cache = {}, {}
    for r in rows:
        name, arm, point = key = r["clip"], r["policy"], int(r["point"])
        check(key not in index, ("duplicate", key))
        index[key] = r
        if r["error"]:
            check(r["error"] == "BufferExceeded" and not any(r[k] for k in QUALITY[3:-1]), key)
            continue
        for k in ("sha256", "recon_sha256"):
            check(len(r[k]) == 64 and all(c in "0123456789abcdef" for c in r[k]), (key, k))
        for k in ("kbps", *METRICS):
            check(isfinite(float(r[k])) and float(r[k]) > 0, (key, k))
        check(float(r["ssim"]) < 1, key)
        frames, bits = int(r["b_frames"]), int(r["b_bits"])
        check((frames == bits == 0 and not r["b_mean_qp"]) or
              (frames > 0 and bits > 0 and bits % 8 == 0 and 0 <= float(r["b_mean_qp"]) <= 51), key)
        result = tuple(r[k] for k in QUALITY[3:])
        check(cache.setdefault((name, r["sha256"]), result) == result, ("inconsistent stream", key))
        if arm == "C" and point == 8000000:
            check(r["sha256"] == controls[name]["stream_sha256"] and
                  r["recon_sha256"] == controls[name]["recon_sha256"], key)
    check(set(index) == {(name, arm, rate) for name in CLIPS for arm in ARMS
                         for rate in points(name)}, "quality grid")
    return index


def bd_rates(index, name, arm, grid):
    # Feed the existing Rust PCHIP implementation only complete four-point curves.
    table = []
    for policy, side in (("C", "reference"), (arm, "wmedia")):
        for point in grid:
            r = index[name, policy, point]
            if r["error"]:
                return dict.fromkeys(METRICS)
            table.append(dict(r, mode="live", side=side, pair=0))
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "rd.csv"
        with path.open("w", newline="") as f:
            writer = csv.DictWriter(f, fieldnames=FIELDS[2:], extrasaction="ignore")
            writer.writeheader()
            writer.writerows(table)
        result, = csv.DictReader(subprocess.check_output([BD, path], text=True).splitlines())
    return {m: None if result[m+"_percent"] == "n/a" else float(result[m+"_percent"])
            for m in METRICS}


def effects(rows):
    # Factorial contrasts on the reported BD-rate differences, in percentage points.
    for arm in ARMS[1:]:
        for metric in METRICS:
            subsets = [a for a in ARMS[1:] if set(a) <= set(arm)]
            values = [rows[a][metric] for a in subsets]
            rows[arm]["effect_" + metric] = None if None in values else round(sum(
                (-1)**(len(arm)-len(a))*rows[a][metric] for a in subsets), 3)


def quality_scores(index):
    for name in CLIPS:
        grids = [("primary", GRID)]
        if name == "exvs":
            grids.append(("diagnostic", (4000000, 6000000, 8000000, 16000000)))
        for label, grid in grids:
            result = {}
            for arm in ARMS[1:]:
                valid = [p for p in grid if not index[name, arm, p]["error"] and
                         not index[name, "C", p]["error"]]
                changed = sum(index[name, arm, p]["sha256"] != index[name, "C", p]["sha256"]
                              for p in valid)
                result[arm] = dict(clip=name, grid=label, policy=arm, paired=len(valid),
                                   changed=changed, **bd_rates(index, name, arm, grid))
            effects(result)
            yield from result.values()


def speed_scores(rows, index):
    schedule = [(name, arm, str(i)) for n, name in enumerate(CLIPS)
                for i, order in enumerate(orders(n)) for arm in order]
    check([(r["clip"], r["policy"], r["pair"]) for r in rows] == schedule, "timing order")
    for r in rows:
        expected = index[r["clip"], r["policy"], 8000000]
        check((r["test"], r["mode"], r["side"], r["point"]) ==
              ("screen", "live", "wmedia", "8000000"), "timing setup")
        check(r["sha256"] == expected["sha256"] and r["kbps"] == expected["kbps"], r)
        check(all(0 < float(r[k]) and isfinite(float(r[k])) for k in TIMING), r)
    pairs = group(rows, "clip", "policy")
    for name in CLIPS:
        for p in ARMS:
            trial, base = pairs[name, p], pairs[name, "C"]
            row = dict(clip=name, policy=p)
            for k in TIMING:
                row[k] = median(float(r[k]) for r in trial)
                row[k+"_ratio"] = median(float(t[k])/float(c[k]) for t, c in zip(trial, base))
            yield row


def decision(quality_rows, timing):
    for arm in ARMS[1:]:
        quality = [r for r in quality_rows if r["grid"] == "primary" and r["policy"] == arm]
        speed = fmean(r["wall_fps_ratio"] for r in timing if r["policy"] == arm)
        valid = [r for r in quality if all(r[k] is not None for k in METRICS)]
        wins = sum(r["ssim"] < 0 and r["vmaf"] < 0 for r in valid)
        complete = len(valid) == len(CLIPS)
        means = {k: fmean(r[k] for r in valid) if complete else None for k in METRICS}
        repeat = (complete and wins >= 3 and means["ssim"] < 0 and means["vmaf"] < 0 and
                  means["psnr"] <= 1 and speed >= 0.95)
        yield dict(policy=arm, valid=len(valid), wins=wins, **means, speed=speed, repeat=int(repeat))


def report(folder, *, write=False):
    index = verified(read(folder / "quality.csv"))
    quality_rows = list(quality_scores(index))
    timing = list(speed_scores(read(folder / "timing.csv"), index))
    verify_table(folder / "curves.csv", quality_rows, write)
    verify_table(folder / "speed.csv", timing, write)
    verify_table(folder / "decision.csv", list(decision(quality_rows, timing)), write)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--collect", type=Path, help="destination without prior Live results")
    mode.add_argument("--audit", type=Path, default=RESULTS)
    args = parser.parse_args()
    if args.collect:
        args.collect.mkdir(parents=True, exist_ok=True)
        path = args.collect / "quality.csv"
        curves(path)
        screen(args.collect / "timing.csv", verified(read(path)))
    report(args.collect or args.audit, write=bool(args.collect))
