"""Measure GTE-2 on frozen Live controls or audit an archive without media."""
import argparse
import hashlib
from pathlib import Path
import subprocess

from corpus import digest
from gte import ROOT, inputs, measure
from gte_report import (ARCHIVE, B, CONTROLS, audit, check, decision, group, predict, read,
                        save, scores, top, verify_table)

RESULTS = ARCHIVE.parent / "tpl"


def controls_for(stage, workspace):
    controls = {r["clip"]: r for r in read(ARCHIVE / "runs.csv")}
    for name, row, source in inputs():
        out = workspace / name
        out.mkdir(parents=True, exist_ok=True)
        old = controls[name]
        check(row["pixel_sha256"] == old["input_sha256"] and row["fps"] == old["fps"], name)
        log, elapsed, cpu, rss = measure(stage, out, source, row["fps"])
        check("test result: ok. 1 passed" in log.read_text(), log)
        for file in ("control.csv", "manifest.csv"):
            expected = [r for r in read(ARCHIVE / file) if r["clip"] == name]
            check([dict(clip=name, **r) for r in read(out / file)] == expected, (name, file))
        stream = digest(out / "control.264", old["stream_sha256"])
        recon = digest(out / "control.yuv", old["recon_sha256"])
        command = ["ffmpeg", "-loglevel", "error", "-xerror", "-err_detect", "explode",
                   "-i", out / "control.264", "-fps_mode", "passthrough", "-pix_fmt", "yuv420p",
                   "-f", "rawvideo", "pipe:1"]
        with subprocess.Popen(command, stdout=subprocess.PIPE) as proc:
            decoded = hashlib.file_digest(proc.stdout, "sha256").hexdigest()
            check(proc.wait() == 0 and decoded == recon, (name, "decoder"))
        receipt = dict(clip=name, fps=row["fps"], input_sha256=row["pixel_sha256"],
                       stream_sha256=stream, recon_sha256=recon, decoded_sha256=decoded,
                       wall_s=f"{elapsed:.3f}", cpu_s=f"{cpu:.3f}", peak_mib=f"{rss:.3f}")
        print(f"{name}: matched control and FFmpeg, {elapsed:.2f}s", flush=True)
        yield name, out, receipt


def collect(folder):
    folder.mkdir(parents=True, exist_ok=False)
    runs, features, timings = [], [], []
    for name, out, receipt in controls_for("tpl", ROOT / "target/gte2"):
        runs.append(receipt)
        features.extend(dict(clip=name, **r) for r in read(out / "tpl.csv"))
        timings.extend(dict(clip=name, **r) for r in read(out / "timings.csv"))
    save(folder / "runs.csv", runs)
    save(folder / "features.csv", features)
    save(folder / "timings.csv", timings)


D = (*B, "local")
T = (*D, "delta_sse", "delta_bits")
MODELS = (("B", B), ("D", D), ("T", T))
BASELINES = (*CONTROLS, "D")


def join(labels, observations):
    features = group(observations, "clip", "pts", "block")
    for r in labels:
        key = r["clip"], r["pts"], r["block"]
        rows = features.pop(key, [])
        check(len(rows) == 1, ("feature coverage", key))
        f = rows[0]
        local, links, tiles, sse, bits = (int(f[k]) for k in
                                         ("local", "links", "tiles", "delta_sse", "delta_bits"))
        check(links == int(r["refs"]) and 0 <= tiles <= 16 * links, ("paths", key))
        check(0 <= local <= 256*255**2 and abs(sse) <= tiles*16*255**2, ("SSE", key))
        if not tiles or not local:
            check(sse == bits == 0, ("identical predictions", key))
        r.update(local=local, tiles=tiles, delta_sse=sse, delta_bits=bits)
    check(not features, "unexpected features")


def verify_controls(folder, receipts="runs.csv"):
    runs = group(read(folder / receipts), "clip")
    for baseline in read(ARCHIVE / "runs.csv"):
        name = baseline["clip"]
        run, = runs.pop((name,))
        check(all(run[k] == baseline[k] for k in
                  ("fps", "input_sha256", "stream_sha256", "recon_sha256")), name)
        check(run["decoded_sha256"] == run["recon_sha256"], ("decoder", name))
        check(all(float(run[k]) > 0 for k in ("wall_s", "cpu_s", "peak_mib")), name)
    check(not runs, "unexpected receipts")


def verify_runs(folder, labels):
    verify_controls(folder)
    times = group(read(folder / "timings.csv"), "clip", "pts")
    for key in group(labels, "clip", "pts"):
        row, = times.pop(key)
        check(int(row["plane_bytes"]) == 3 * 1920 * 1080 and
              all(int(row[k]) > 0 for k in ("local_ns", "project_ns", "scratch_bytes")), key)
    check(not times, "unexpected timings")


def report(folder, *, write=False):
    labels = audit(ARCHIVE)
    check(all(r["min_credit"] >= 0 for r in labels), "trial exceeded VBV credit")
    verify_runs(folder, labels)
    join(labels, read(folder / "features.csv"))
    models = predict(labels, MODELS)
    windows, summary = scores(labels, "T", BASELINES)
    for row in summary:
        probes = [r for r in labels if r["clip"] == row["clip"]]
        unlinked = [r for r in probes if not int(r["refs"])]
        row["unlinked"] = len(unlinked)
        row["unlinked_dependent_changed"] = sum(r["dependent"] != 0 for r in unlinked)
        row["unlinked_positive"] = sum(r["net"] > 0 for r in unlinked)
        for policy in (*BASELINES, "T", "oracle"):
            picks = [r for window in group(probes, "pts").values() for r in top(window, policy)]
            row[f"{policy}_positive"] = sum(r["net"] > 0 for r in picks)
            row[f"{policy}_zero"] = sum(r["net"] == 0 for r in picks)
            row[f"{policy}_negative"] = sum(r["net"] < 0 for r in picks)
    result = decision(summary, "T", BASELINES)
    probes = [{k: r[k] for k in ("clip", "pts", "block", "net", *BASELINES, "T")} for r in labels]
    for file, rows in (("probes", probes), ("models", models), ("windows", windows),
                       ("scores", summary), ("decision", [result])):
        verify_table(folder / f"{file}.csv", rows, write)
    print(result)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    action = parser.add_mutually_exclusive_group()
    action.add_argument("--collect", type=Path, help="collect and score in a fresh directory")
    action.add_argument("--audit", type=Path, default=RESULTS, help="verify saved results offline")
    args = parser.parse_args()
    if args.collect:
        collect(args.collect)
        report(args.collect, write=True)
    else:
        report(args.audit)
