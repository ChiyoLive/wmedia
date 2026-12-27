"""Compare four software encoders. No acceptance decisions or tuning."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
import json
import math
import os
from pathlib import Path
import re
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from types import SimpleNamespace

import _common  # noqa: F401
import corpus
import cpu_load
import encode
import ipbench
import live_delay
import process
import report
import selection
import study_latency
import tracks


PROTOCOL = 2
PRODUCT = ("baseline", "zero", "live", "recording")
IP = ("ip-base-qp", "ip-high-qp", "ip-base-abr", "ip-high-abr")
PRESETS = {"wmedia": ("mac-dev4",),
           "x264": ("ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow"),
           "openh264": ("low", "medium", "high"),
           "rusty": ("fast", "balanced", "quality", "gop")}
DEFAULT = {"wmedia": "mac-dev4", "x264": "veryfast", "openh264": "medium", "rusty": "fast"}
OFFLINE = dict(DEFAULT, x264="medium", openh264="high")


def variants(mode, extended):
    defaults = OFFLINE if mode == "recording" else DEFAULT
    for engine, default in defaults.items():
        # The parallel batch path trades B pictures for independent GOPs.
        # Always show it alongside the default B-capable rusty_h264 path.
        choices = (default, "gop") if mode == "recording" and engine == "rusty" else (default,)
        for preset in PRESETS[engine] if extended else choices:
            if preset != "gop" or mode == "recording":
                yield engine, preset


@dataclass(frozen=True)
class Case:
    folder: Path
    source: encode.Input
    mode: str
    engine: str
    preset: str
    point: int
    streams: int
    cpus: int

    @property
    def threads(self):
        return 1 if self.mode in IP else max(1, self.cpus // self.streams)

    @property
    def profile(self):
        return "baseline" if self.mode == "baseline" or self.mode.startswith("ip-base") else "high"

    @property
    def track(self):
        return self.mode if self.mode in ("live", "recording") else "zero"

    @property
    def rc(self):
        if self.mode == "recording":
            return "crf" if self.engine in ("wmedia", "x264") else "qp"
        return "qp" if self.mode.endswith("-qp") else "abr"

    @property
    def keyint(self):
        return 60 if self.mode in IP else tracks.keyint(self.track, self.source.fps)

    @property
    def key(self):
        return f"{self.engine}-{self.preset}"

    @property
    def src(self):
        w, h = map(int, self.source.size.split("x"))
        return self.source.path, w, h, self.source.fps, self.source.frames

    def command(self):
        src, w, h, rate, n = self.src
        env = {k: v for k, v in os.environ.items()
               if not k.startswith(("WMEDIA_BENCH_", "RUSTY_", "RFF_", "RS_H264_", "WMEDIA_PACKET_EVENTS"))}
        env["RUSTY_THREADS"] = str(self.threads)
        if self.engine == "openh264":
            cmd = [self.folder / "ohbench", src, h, self.point, n, w, rate.numerator, rate.denominator,
                   "study", self.profile, self.rc, self.preset, min(16, self.threads), self.keyint]
        elif self.mode in IP:
            label = "rusty-fast" if self.engine == "rusty" else self.engine
            cmd = ipbench.command(self.folder, self.src, self.mode.split("-")[1], self.rc,
                                  self.point, label, False)
        elif self.engine == "rusty":
            # The wrapper names the two immediate-output APIs zero (Baseline)
            # and live (High). Live allows a shorter delay than the ceiling.
            path = "zero" if self.mode == "baseline" else "live"
            if self.mode == "recording":
                path = "gop" if self.preset == "gop" else "recording"
            cmd = [self.folder / "rusty_control", src, w, h, rate.numerator, rate.denominator,
                   n, path, "fast" if path == "gop" else self.preset, self.rc, self.point, self.keyint]
        else:
            ours = self.engine == "wmedia"
            cfg = SimpleNamespace(mode=self.track, execution="machine", profile=self.profile,
                                  no_bframes=False, flat_b=False, test="confirm", workers=self.threads,
                                  slices=min(16, self.threads), encoder=self.folder / "wmedia_bench",
                                  x264_threads="auto" if self.streams == 1 else str(self.threads))
            if ours:
                cfg.tools, base = tracks.preset(self.preset, self.track, profile=self.profile)
                env = tracks.execution_env(cfg, base)
            cmd = tracks.command(cfg, src, h, self.point, ours, width=w, fps=rate, frames=n)
            if not ours:
                cmd[cmd.index("--preset") + 1] = self.preset
                cmd[cmd.index("--profile") + 1] = self.profile
        return list(map(str, cmd)), env


def execution(case, data, log):
    """Report effective parameters. A requested thread budget is not CPU usage."""
    if case.engine == "x264":
        settings = re.search(rb"x264 - core [^\x00]+", data[:8192])
        caps = re.search(r"using cpu capabilities: (.+)", log)
        if not settings or not caps or "none!" in caps[1]:
            raise ValueError("missing x264 SEI or CPU optimizations")
        values = dict(re.findall(r"\b([a-z0-9_]+)=(\S+)", settings[0].decode("ascii")))
        threads = int(values.get("threads", "0"))
        depth = int(values.get("rc_lookahead", "0"))
        if (values.get("keyint") != str(case.keyint) or threads < 1 or
                ((case.streams > 1 or case.mode in IP) and threads != case.threads) or
                (case.track == "zero" and (depth or values.get("bframes") != "0" or values.get("mbtree") != "0"
                                           or (threads > 1 and values.get("sliced_threads") != "1")))):
            raise ValueError(f"unexpected x264 settings: {settings[0]!r}")
        if case.streams == 1 and case.mode in PRODUCT and case.preset == (
                OFFLINE if case.mode == "recording" else DEFAULT)["x264"]:
            tracks.x264_tag(data, case.track, "auto", case.source.fps)
        return dict(threads=threads, lookahead=depth, cpu=caps[1], settings=settings[0].decode("ascii"))
    if case.engine == "wmedia":
        found = re.search(r"track workers=(\d+) slices=(\d+) lookahead=(\d+) keyint=(\d+)", log)
        expected = case.threads, min(16, case.threads), tracks.LOOKAHEAD[case.track], case.keyint
        if not found or tuple(map(int, found.groups())) != expected:
            raise ValueError("unexpected wmedia settings")
        return dict(threads=case.threads, lookahead=expected[2])
    if case.engine == "openh264":
        match = re.search(r"v2\.7\.0 threads=(\d+) slices=(\d+) keyint=(\d+)", log)
        if not match or int(match[2]) != min(case.threads, 16) or int(match[3]) != case.keyint:
            raise ValueError("unexpected OpenH264 settings")
        return dict(threads=int(match[1]), lookahead=0)
    if case.mode == "recording":
        # The batch API accepts the entire input. Do not infer worker
        # utilization or a streaming lookahead from the process budget.
        return dict(threads=None, lookahead=None)
    return dict(threads=1, lookahead=0)


def run(case, cwd):
    cmd, env = case.command()
    with (cwd / "log").open("w+") as log:
        try:
            wall, cpu, rss = process.timed(cmd, log, cwd=cwd, env=env)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(f"{case.key} exit {error.returncode}: {log.read()[-700:]}") from error
    return wall, cpu, rss


def quality(source, stream):
    metrics = encode.quality(source, stream, source.frames, encode.QUALITY, step=1)
    if not all(math.isfinite(x) for x in metrics.values()):
        raise ValueError("nonfinite quality")
    # encode.quality reads FFmpeg's SSIM in dB. track_bd takes linear SSIM
    # and transforms it exactly once before integrating the curves.
    metrics["ssim"] = 1 - 10 ** (-metrics["ssim"] / 10)
    if not 0 <= metrics["ssim"] < 1:
        raise ValueError("SSIM outside [0, 1)")
    return metrics


def decoded_stream(stream, src):
    """Count decoded frames before a two-input quality filter can repeat the last frame."""
    probe = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-show_entries",
                            "stream=width,height,has_b_frames,pix_fmt,nb_read_frames:packet=size",
                            "-of", "json", stream], capture_output=True, text=True, check=True)
    result = json.loads(probe.stdout)
    video, = result["streams"]
    count = video.get("nb_read_frames")
    if count != str(src.frames):
        raise ValueError(f"FFprobe decoded {count} pictures, expected {src.frames}")
    if (probe.stderr or video["pix_fmt"] != "yuv420p" or
            f"{video['width']}x{video['height']}" != src.size):
        raise ValueError(f"unexpected decoded format: {video}, {probe.stderr[-200:]}")
    return [int(p["size"]) for p in result["packets"]], video["has_b_frames"], int(count)


def inspect(case, cwd):
    """Validate every point outside timing. Count all Annex B bytes in decoding order."""
    stream = cwd / "stream.264"
    data = stream.read_bytes()
    info = execution(case, data, (cwd / "log").read_text())
    src = case.source
    idrs = tracks.check_idrs(data, src.frames, case.keyint, periodic=case.mode in IP)
    # Tools may use a subset of the requested High profile (e.g. ultrafast).
    sps = set(re.findall(rb"\x00\x00\x01[\x07\x27\x47\x67](...)", data, re.S))
    if len(sps) != 1:
        raise ValueError("missing or changing SPS profile/constraints/level")
    header = sps.pop()
    if header[0] not in (66, 77, 100) or (case.profile == "baseline" and header[0] != 66):
        raise ValueError(f"invalid SPS {header.hex()}")
    if case.mode in PRODUCT and case.engine == "wmedia" and case.track == "zero":
        if tracks.zero_profile(data) != case.profile:
            raise ValueError("unexpected ZeroLatency profile")
    sizes, bframes, info["decoded"] = decoded_stream(stream, src)
    if case.track == "zero" and bframes:
        raise ValueError("reordered immediate output")
    if case.mode in IP:
        trace = subprocess.run(["ffmpeg", "-nostdin", "-nostats", "-hide_banner", "-xerror",
                                "-i", stream, "-c:v", "copy", "-bsf:v", "trace_headers", "-f", "null", "-"],
                               text=True, stderr=subprocess.PIPE, check=True)
        traced, _ = ipbench.inspect(trace.stderr, src.frames, case.mode.split("-")[1],
                                    case.point if case.rc == "qp" else None)
        if traced != sizes:
            raise ValueError("packet sizes disagree with the header trace")
    if len(sizes) != src.frames or sum(sizes) != len(data) or min(sizes) <= 0:
        raise ValueError("incomplete packet accounting")
    if case.engine != "x264" and not (case.engine == "rusty" and case.mode == "recording"):
        name = f"latency_{case.point}.csv" if case.engine == "wmedia" and case.rc == "qp" else "latency.csv"
        rows = list(report.rows(cwd / name))
        if [int(r["packet_bytes"]) for r in rows] != sizes:
            raise ValueError("packet sizes disagree with encoder")
        if case.engine == "wmedia" and case.track != "zero":
            info["delay"], info["pending"] = live_delay.candidate_delay(rows)
    if case.track == "zero" or case.engine == "openh264" or (case.engine == "rusty" and case.mode == "live"):
        info["delay"] = 0
    if case.mode == "live" and case.engine == "x264" and case.preset == "veryfast":
        expected = tracks.x264_tag(data, "live", "auto", src.fps)
        info["delay"], info["pending"], info["probe_sha256"] = live_delay.reference_delay(
            case.src, case.point, "auto", expected)
    if case.rc == "abr":
        info["first_over"], info["debt"] = tracks.budget_debt(sizes, case.point, src.fps)
    metrics = quality(src, stream)
    return dict(**info, **metrics, kbps=float(8 * len(data) * src.fps / (1000 * src.frames)),
                idrs=len(idrs), sps=header.hex(), reorder=bframes, sha256=corpus.digest(stream),
                slices=len(re.findall(rb"\x00\x00\x01[\x01\x21\x41\x61\x05\x25\x45\x65]", data)))


def verify(case):
    with tempfile.TemporaryDirectory() as tmp:
        cwd = Path(tmp)
        run(case, cwd)
        return inspect(case, cwd)


def speed(case, checked):
    """A trial is complete when the last independent process has drained."""
    with tempfile.TemporaryDirectory() as tmp:
        dirs = [Path(tmp) / str(i) for i in range(case.streams)]
        for cwd in dirs:
            cwd.mkdir()
        gate = threading.Barrier(case.streams, timeout=30)

        def task(cwd):
            gate.wait()
            start = time.monotonic()
            elapsed, cpu, mem = run(case, cwd)
            return start, elapsed, cpu, mem

        with ThreadPoolExecutor(max_workers=case.streams) as pool:
            usage = list(pool.map(task, dirs))
        elapsed = max(t + dt for t, dt, *_ in usage) - min(u[0] for u in usage)
        cpu = sum(u[2] for u in usage)
        frames = case.source.frames * case.streams
        rates = []
        for cwd in dirs:
            path = cwd / "stream.264"
            if corpus.digest(path) != checked["sha256"]:
                # x264 can schedule threaded rate control differently.
                if case.engine != "x264" or checked["threads"] == 1:
                    raise ValueError("timing changed the verified stream")
                data = path.read_bytes()
                if execution(case, data, (cwd / "log").read_text())["settings"] != checked["settings"]:
                    raise ValueError("x264 changed settings")
                tracks.check_idrs(data, case.source.frames, case.keyint, periodic=False)
            rates.append(float(path.stat().st_size * 8 * case.source.fps / (case.source.frames * 1000)))
        return dict(fps=frames / elapsed, slowest=case.source.frames / max(u[1] for u in usage),
                    ms=cpu * 1000 / frames, cores=cpu / elapsed, rss=sum(u[3] for u in usage),
                    kbps=sum(rates) / len(rates))


def inputs(manifest, split, names):
    if not split and not names:
        raise ValueError("select --input or --split")
    if names and len(set(names)) != len(names):
        raise ValueError("duplicate --input")
    allowed = (*selection.DEVELOPMENT, "comparison")
    rows = {k: v for k, v in selection.pinned(manifest, "video").items()
            if v["split"] in allowed and (not split or v["split"] == split) and (not names or k in names)}
    if not rows or names and set(rows) != set(names):
        raise ValueError("unknown or ineligible study inputs")
    return rows


def provenance(args, cpus):
    tracks.check_control_version(SimpleNamespace(execution="machine", x264_version=None), ["live"])
    version = subprocess.check_output([args.bin / "rusty_control", "--version"], text=True).strip()
    if version != "rusty_h264-cli 1.0.0":
        raise ValueError(f"unexpected rusty_h264 version: {version}")
    files = {}
    for tool in ("wmedia_bench", "ohbench", "rusty_control", "x264", "ffmpeg", "ffprobe"):
        path = shutil.which(tool) if tool in ("x264", "ffmpeg", "ffprobe") else args.bin / tool
        if not path:
            raise ValueError(f"missing {tool}")
        files[tool] = corpus.digest(Path(path))
    modules = (tracks, encode, ipbench, live_delay, cpu_load, process, study_latency)
    drivers = [Path(__file__), *(Path(m.__file__) for m in modules)]
    return dict(protocol=PROTOCOL, cpu=process.machine(), cpus=cpus, platform=sys.platform, binaries=files,
                drivers={p.name: corpus.digest(p) for p in drivers},
                preset=corpus.digest(tracks.PRESETS["mac-dev4"]), rounds=args.rounds,
                x264=tracks.X264_VERSION, openh264="2.7.0", rusty="1.0.0",
                ffmpeg=subprocess.check_output(["ffmpeg", "-version"], text=True).splitlines()[0])


def save(path, record):
    tmp = path.with_suffix(".partial")
    tmp.write_text(json.dumps(record, allow_nan=False, sort_keys=True) + "\n")
    tmp.replace(path)


def measure(args, cases, row, guard, timed):
    case = cases[0]
    label = f"{case.source.name}.{case.mode}.{case.streams}.{case.point}"
    path = args.output / (label + ".json")
    group = dict(clip=case.source.name, content=row["content_id"], split=row["split"],
                 category=row["category"], tags=row["tags"], size=case.source.size, fps=str(case.source.fps),
                 frames=case.source.frames, input_sha256=case.source.sha, mode=case.mode, streams=case.streams,
                 point=case.point, engines=[c.key for c in cases], timed=timed, paced=timed and args.latency)
    record = json.loads(path.read_text()) if path.exists() else dict(group=group, quality={})
    if record["group"] != group:
        raise ValueError(f"{label} settings changed, use a new output directory")
    quality = record["quality"]
    for c in cases:
        if c.key in quality:
            continue
        start = time.monotonic()
        print("verify", label, c.key, flush=True)
        try:
            quality[c.key] = dict(status="ok", rc=c.rc, **verify(c))
        except (ValueError, subprocess.CalledProcessError) as exc:
            message = str(exc) + " " + str(getattr(exc, "stderr", "") or "")[-200:]
            if not args.keep_going:
                raise
            quality[c.key] = dict(status="failed", rc=c.rc, error=message)
        q = quality[c.key]
        print("checked", label, c.key, round(time.monotonic()-start, 1), q.get("kbps"), q.get("vmaf"),
              q.get("sps"), q.get("error", ""), flush=True)
        save(path, record)
    valid = [c for c in cases if quality[c.key]["status"] == "ok"]
    if timed and valid:
        def trials(measurement):
            for i in range(args.rounds):
                for c in valid if i % 2 == 0 else reversed(valid):
                    yield dict(key=c.key, trial=i+1, **measurement(c, quality[c.key]))

        key = (case.mode, case.source.name, case.point)
        if "trials" not in record:
            record["trials"] = guard.run(key, lambda: trials(speed))
            save(path, record)
            print("timed", label, len(record["trials"]), flush=True)
        if args.latency and "paced" not in record:
            record["paced"] = guard.run(key, lambda: trials(study_latency.measure))
            save(path, record)
            print("paced", label, len(record["paced"]), flush=True)
    return len(valid) == len(cases)


def ladder(mode, height):
    return list(ipbench.QPS) if mode.endswith("-qp") else tracks.ladder(
        "recording" if mode == "recording" else "zero", height)


def main(argv, prog):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    parser.add_argument("--bin", type=Path, required=True, help="wmedia_bench, ohbench and rusty_control")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--input", action="append", help="locked video ID, repeatable")
    parser.add_argument("--split", choices=(*selection.DEVELOPMENT, "comparison"))
    parser.add_argument("--manifest", type=Path, default=tracks.DEFAULT)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--mode", choices=PRODUCT + IP, required=True, action="append")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--streams", action="append", type=int, choices=(1, 2, 4, 8, 16))
    parser.add_argument("--presets", action="store_true", help="sweep preset choices within the same task")
    parser.add_argument("--latency", action="store_true", help="also probe paced output of streaming modes")
    parser.add_argument("--match-vmaf", type=int, metavar="SCORE",
                        help="separately time offline points measured within one VMAF of SCORE")
    parser.add_argument("--keep-going", action="store_true", help="retain invalid encodes as failed points")
    group = parser.add_mutually_exclusive_group()
    group.add_argument("--screen", action="store_true", help="only measure the speed anchor")
    group.add_argument("--quality-only", action="store_true")
    group.add_argument("--all-points", action="store_true", help="also time the other three points")
    args = parser.parse_args(argv)
    args.streams = args.streams or [1]
    if args.rounds < 3 or len(set(args.mode)) != len(args.mode) or len(set(args.streams)) != len(args.streams):
        parser.error("at least three rounds and no repeated modes or stream counts")
    if max(args.streams) > 1 and not set(args.mode) <= {"zero", "baseline"}:
        parser.error("concurrency requires immediate output")
    if args.presets and set(args.mode) - set(PRODUCT):
        parser.error("use the fixed controls for I/P")
    if args.latency and (args.quality_only or set(args.mode) - {"baseline", "zero", "live"}):
        parser.error("a paced probe needs a timed streaming mode")
    if args.match_vmaf is not None and (not 0 < args.match_vmaf < 100 or args.screen or
                                         args.quality_only or "recording" not in args.mode):
        parser.error("matching requires a full Recording ladder and an integer score from 1 to 99")
    if any(k.startswith(("WMEDIA_BENCH_", "WMEDIA_PACKET_EVENTS")) for k in os.environ):
        parser.error("unset benchmark overrides")
    rows = inputs(args.manifest, args.split, args.input)
    args.bin = args.bin.resolve()
    cpus = process.available_cpus()
    machine = provenance(args, cpus)
    args.output.mkdir(exist_ok=True, parents=True)
    identity = args.output / "run.json"
    if identity.exists() and json.loads(identity.read_text()) != machine:
        raise ValueError("build, machine or protocol changed, use a new directory")
    save(identity, machine)
    guard = None if args.quality_only else cpu_load.LoadGuard(args.output / f"load-{time.time_ns()}.csv")
    ok = True
    for name, row in rows.items():
        src = encode.Input(name, row["pixel_sha256"], selection.checked_path(row, args.root, "video").resolve(),
                           int(row["frame_count"]), corpus.rate(row["fps"]), "{width}x{height}".format(**row))
        for streams in args.streams:
            for mode in args.mode:
                points = ladder(mode, int(row["height"]))
                anchor = points[1 if mode == "recording" else 2]
                for point in [anchor] if args.screen else points:
                    cases = [Case(args.bin, src, mode, name_, preset, point, streams, cpus)
                             for name_, preset in variants(mode, args.presets)]
                    timed = not args.quality_only and (args.all_points or point == anchor)
                    ok &= measure(args, cases, row, guard, timed)
                if mode == "recording" and args.match_vmaf is not None:
                    ok &= match(args, cases, guard)
    if not ok:
        raise ValueError("one or more streams failed verification, see study records")


def next_point(measured, target):
    """Only vary the quantizer. Never estimate speed or report interpolated quality."""
    values = sorted((int(p), q["vmaf"]) for p, q in measured.items() if q["status"] == "ok")
    if not values or min(abs(score - target) for _, score in values) <= 0.5:
        return None
    for (lo, high), (hi, low) in zip(values, values[1:]):
        if high >= target >= low and hi - lo > 1:
            return max(lo + 1, min(hi - 1, round(lo + (high - target) * (hi - lo) / (high - low))))
    if values[0][1] < target and values[0][0] > 12:
        return max(12, values[0][0] - 5)
    if values[-1][1] > target and values[-1][0] < 47:
        return min(47, values[-1][0] + 5)
    return None


def match(args, cases, guard):
    """Independent timing group near a requested VMAF for the offline task."""
    src = cases[0].source
    path = args.output / f"{src.name}.match.json"
    if path.exists():
        if json.loads(path.read_text())["target"] != args.match_vmaf:
            raise ValueError("changed VMAF target")
        return json.loads(path.read_text())["ok"]
    records = {}
    for point in tracks.RECORDING_CRF:
        base = args.output / f"{src.name}.recording.1.{point}.json"
        records[str(point)] = json.loads(base.read_text())["quality"]
    match_cases, selected, extra = [], {}, {}
    ok = True
    for c in cases:
        measured = {p: values[c.key] for p, values in records.items()}
        if any(q["status"] != "ok" for q in measured.values()):
            continue
        extra[c.key] = {}
        for _ in range(4):
            point = next_point(measured, args.match_vmaf)
            if point is None or str(point) in measured:
                break
            print("match", src.name, c.key, point, flush=True)
            try:
                result = verify(replace(c, point=point))
            except (ValueError, subprocess.CalledProcessError) as exc:
                if not args.keep_going:
                    raise
                extra[c.key][str(point)] = dict(status="failed", rc=c.rc, error=str(exc))
                ok = False
                break
            measured[str(point)] = extra[c.key][str(point)] = dict(status="ok", rc=c.rc, **result)
        best = min(measured, key=lambda p: (abs(measured[p]["vmaf"] - args.match_vmaf), int(p)))
        if abs(measured[best]["vmaf"] - args.match_vmaf) <= 1:
            selected[c.key] = int(best)
            match_cases.append(replace(c, point=int(best)))

    def trials():
        for i in range(args.rounds):
            for c in match_cases if i % 2 == 0 else reversed(match_cases):
                checked = (records[str(c.point)][c.key] if str(c.point) in records
                           else extra[c.key][str(c.point)])
                yield dict(key=c.key, trial=i+1, **speed(c, checked))

    timed = guard.run(("match", src.name, args.match_vmaf), trials) if match_cases else []
    save(path, dict(target=args.match_vmaf, extra=extra, selected=selected, trials=timed, ok=ok))
    return ok
