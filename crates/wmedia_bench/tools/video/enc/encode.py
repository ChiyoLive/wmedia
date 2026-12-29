"""Check encoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass, replace
from fractions import Fraction
from importlib import import_module
from pathlib import Path
import re
from statistics import geometric_mean, mean
import subprocess
import sys
import tempfile

import _common  # noqa: F401
from corpus_manifest import rate
import driver
import selection
import tracks
import cpu_load
import process
import records
import streams

RESULTS = records.BENCH / "research/video/enc/results.csv"
UNITS = {"fps": "1/s", "cpu": "ms/frame", "memory": "MiB", "first_packet": "ms",
         "latency_p50": "ms", "latency_p95": "ms", "latency_p99": "ms",
         "kbps": "kbit/s", "psnr": "dB", "ssim": "dB", "vmaf": "1"}
QUALITY = ("psnr", "ssim", "vmaf")
RECORDS = records.Records("encoder", ("gpu", "driver", "encoder", "backend", "version", "input_id", "input_sha256",
                                      "settings", "point", "threads"),
                          ("gpu", "input_id", "input_sha256", "settings", "point", "threads", "backend"), UNITS,
                          # FFmpeg gives NVENC no pictures from Direct3D 12, so one run serves both.
                          free=("backend",))
SOFTWARE = "software"
# The encoders of Windows and what tells FFmpeg to take the same one.
MF = {"mf-software": 0, "mf-hardware": 1}
BACKENDS = (SOFTWARE, "nvenc-d3d12", "nvenc-d3d11", *MF)
SETTINGS = tracks.MODES
# Stream locks carry frame counts, but no playback rate. The GPU, mux and decode trials use 60 Hz.
STREAM_FPS = Fraction(60)
# Same quality, more bits: how many percent count as worse.
WORSE = 1

# NVENC. Encoded pictures stay on the GPU between the decoder and the encoder. The clip starts in CPU memory.
REFERENCE = "nvenc-d3d11"
QP = "qp=28"
# What the settings of our driver mean to FFmpeg. It would give each picture type its own QP.
NVENC = ["-c:v", "h264_nvenc", "-preset", "p4", "-profile:v", "high", "-g", 120, "-rc", "constqp", "-qp", 28,
         "-i_qfactor", 1, "-i_qoffset", 0, "-b_qfactor", 1, "-b_qoffset", 0]
GPU_SETTINGS = {"live": ["-tune", "ll", "-bf", 0], "recording": ["-tune", "hq", "-bf", 2]}
# Media Foundation. The pictures come from memory.
MF_POINT = "quality=70"
MF_SETTINGS = {"live": ["-bf", 0], "recording": ["-bf", 2]}
# How many times as long the longer of two runs is.
REPEAT = 5
# Same settings, same work: how far our stream may be from FFmpeg's.
SIZE = 0.01
PSNR = 0.1
# FFmpeg cannot switch on CABAC or the low latency of the software encoder of Windows. The first makes our stream
# smaller, the second makes it larger, because it cuts each picture into several slices.
FREE_SIZE = (-0.2, 0.05)

X264 = {"zero": ["-preset", "veryfast", "-tune", "zerolatency"],
        "live": ["-preset", "veryfast"], "recording": ["-preset", "medium"]}


@dataclass(frozen=True)
class Input:
    name: str
    sha: str
    path: Path
    frames: int
    fps: Fraction
    size: str = ""  # Blank for a stream.

    def source(self, repeat=False):
        if not self.size:
            return ["-i", self.path]
        loop = ["-stream_loop", -1] if repeat else []
        return [*loop, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", self.size, "-r", str(self.fps), "-i", self.path]

    def points(self, settings):
        kind = "crf" if settings == "recording" else "bitrate"
        return [f"{kind}={v}" for v in tracks.ladder(settings, int(self.size.split("x")[1]))]


@dataclass(frozen=True)
class Case:
    """What wmedia and FFmpeg encode in the same way."""
    source: Input
    settings: str
    point: str
    backends: tuple
    threads: int | None = None
    slices: int | None = None
    reference_threads: int = 0

    @property
    def software(self):
        return self.backends == (SOFTWARE,)

    @property
    def mf(self):
        return self.backends[0] in MF

    def repeat_raw(self, frames):
        if frames <= self.source.frames:
            return False
        if self.software or not self.source.size or frames != self.source.frames * REPEAT:
            raise ValueError(f"{self}: only the longer trial of a system encoder can repeat its input")
        return True

    def about(self):
        return {"input_id": self.source.name, "input_sha256": self.source.sha, "settings": self.settings,
                "point": self.point, "threads": str(self.threads or "")}

    def protocol(self, args):
        source = self.source
        prefix = f"h264/{source.size or 'stream'}/{source.fps}Hz/{source.frames}frames"
        if self.mf:
            return f"{prefix}/mf-g120/x{REPEAT}"
        if not self.software:
            return f"{prefix}/nvenc-p4-g120/x{REPEAT}"
        policy = f"high/g{tracks.keyint(self.settings, source.fps)}/slices={self.slices}/x264={self.reference_threads or 'auto'}"
        return f"{prefix}/{policy}/vmaf-step={args.vmaf_step}" if args.action == "quality" else f"{prefix}/{policy}"

    def __str__(self):
        return f"{self.source.name} for {self.settings} at {self.point}"


def inputs(args):
    """Choose raw clips and/or GPU streams before reading or hashing any files."""
    names = args.input or []
    locked = streams.pinned() if names and not args.split and not args.set else {}
    stream_names = [n for n in names if n in locked]
    raw_names = [n for n in names if n not in stream_names]
    raw, encoded = {}, {}
    if args.set:
        encoded = selection.encoded(args)
    else:
        if args.split or raw_names:
            raw = selection.clips("video", args.manifest, args.split, raw_names)
        if stream_names:
            encoded = selection.encoded(args, names=stream_names, locked=locked)
    if encoded and not any(b.startswith("nvenc") for b in args.backend):
        raise ValueError("encoded input requires an NVENC backend")
    if any(r["needs"] or not int(r["frames"]) for r in encoded.values()):
        raise ValueError("NVENC requires decodable, non-empty video")
    found = {name: Input(name, r["pixel_sha256"], selection.checked_path(r, args.root, "video"),
                         int(r["frame_count"]), rate(r["fps"]), "{width}x{height}".format(**r))
             for name, r in raw.items()}
    return found | {name: Input(name, r["stream_sha256"], selection.checked_path(r, args.root, "stream"),
                                int(r["frames"]), STREAM_FPS) for name, r in encoded.items()}


def cases(args):
    """Each selected input must have a usable backend and mode."""
    found, sources = [], inputs(args)
    auto = args.threads in (None, "auto")
    threads = min(255, process.available_cpus()) if auto else int(args.threads)
    slices = min(threads, 16) if args.slices is None else args.slices
    for name, source in sources.items():
        if args.input and name not in args.input:
            continue
        previous = len(found)
        gpus = tuple(b for b in args.backend if b.startswith("nvenc") and (not source.size or b == "nvenc-d3d11"))
        for settings in args.settings:
            if source.size and SOFTWARE in args.backend:
                point = source.points(settings)[1 if settings == "recording" else 2]
                found.append(Case(source, settings, point, (SOFTWARE,), threads, slices, 0 if auto else threads))
            if gpus and settings in GPU_SETTINGS:
                found.append(Case(source, settings, QP, gpus))
            if source.size and settings in MF_SETTINGS:
                # Each is compared with itself inside FFmpeg.
                found += [Case(source, settings, MF_POINT, (b,)) for b in args.backend if b in MF]
        if len(found) == previous:
            raise ValueError(f"no input fits these options for {name}")
    if not found:
        raise ValueError("no input fits these options")
    return found


def wmedia(args, case, backend, *rest):
    source, (kind, value) = case.source, case.point.split("=")
    size = ["--size", source.size] if source.size else []
    threads = ["--threads", case.threads, "--slices", case.slices] if case.software else []
    return [args.bin, "enc", "h264", "run", source.path, *size, "--backend", backend, "--settings", case.settings,
            f"--{kind}", value, *threads, "--fps", str(source.fps), *rest]


def ffmpeg(case, frames, *output, executable="ffmpeg"):
    if case.software:
        hardware, (kind, value) = [], case.point.split("=")
        rate = ["-crf", value] if kind == "crf" else ["-b:v", value, "-maxrate", value, "-bufsize", value]
        codec = ["-c:v", "libx264", "-profile:v", "high", "-threads:v", case.reference_threads,
                 *X264[case.settings], "-g", tracks.keyint(case.settings, case.source.fps), *rate]
    elif case.mf:
        hardware, (_, value) = [], case.point.split("=")
        codec = ["-c:v", "h264_mf", "-hw_encoding", MF[case.backends[0]], "-profile:v", 100, "-g", 120,
                 "-rate_control", "quality", "-quality", value, *MF_SETTINGS[case.settings], "-pix_fmt", "nv12"]
    else:
        hardware = [] if case.source.size else ["-hwaccel", "d3d11va", "-hwaccel_output_format", "d3d11"]
        codec = [*NVENC, *GPU_SETTINGS[case.settings]]
    return [executable, "-hide_banner", "-nostdin", "-nostats", "-y", "-benchmark", *hardware,
            *case.source.source(repeat=case.repeat_raw(frames)),
            "-fps_mode", "passthrough", "-frames:v", frames, *codec, *output]


def execute(cmd):
    """Run a program and return its log, CPU seconds and peak memory in MiB."""
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        try:
            _, cpu, memory = process.timed(cmd, log)
        except subprocess.CalledProcessError as error:
            log.seek(0)
            raise ValueError(f"{Path(str(cmd[0])).stem} failed: {log.read().strip()[-300:]}") from error
        log.seek(0)
        return log.read(), cpu, memory


def counted(text, frames, what):
    """Fail unless FFmpeg reports all pictures."""
    found = re.findall(r"\bframe=\s*(\d+)", text)
    if not found or int(found[-1]) != frames:
        raise ValueError(f"FFmpeg {what} {found[-1] if found else 'no'} pictures instead of {frames}")


def quality(source, stream, frames, metrics=("psnr",), checksums=None, step=5):
    """Quality of the coded pictures. Fails if FFmpeg cannot decode all of them, or not to what our encoder has."""
    # Raw streams have no times. The number of the picture takes their place.
    filters = {"psnr": "psnr", "ssim": "ssim", "vmaf": f"libvmaf=n_threads=4:n_subsample={step}"}
    clock = f"settb={source.fps.denominator}/{source.fps.numerator},setpts=N"
    count, n = len(metrics) + bool(checksums), range(len(metrics))
    graph = [f"[0:v]{clock},split={count}{''.join(f'[a{i}]' for i in range(count))}",
             f"[1:v]trim=end_frame={frames},{clock},split={len(metrics)}{''.join(f'[b{i}]' for i in n)}",
             *(f"[a{i}][b{i}]{filters[metrics[i]]}[o{i}]" for i in n)]
    outputs = [v for i in n for v in ("-map", f"[o{i}]", "-fps_mode", "passthrough", "-f", "null", "-")]
    with tempfile.TemporaryDirectory() as folder:
        decoded = Path(folder) / "decoded"
        if checksums:
            outputs += ["-map", f"[a{count - 1}]", "-fps_mode", "passthrough", "-c:v", "rawvideo", "-pix_fmt", "yuv420p",
                        "-f", "framecrc", decoded]
        text, *_ = execute(["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-xerror", "-err_detect", "explode",
                            "-f", "h264", "-i", stream, *source.source(), "-filter_complex", ";".join(graph), *outputs])
        counted(text, frames, "decodes")
        if checksums:
            theirs = [line.split(",")[-1].strip() for line in decoded.read_text().splitlines() if line[:1] != "#"]
            ours = checksums.read_text().split()
            wrong = [i for i, (a, b) in enumerate(zip(ours, theirs, strict=True)) if a != b]
            if wrong:
                raise ValueError(f"FFmpeg decodes {len(wrong)} pictures to other samples, first {wrong[0]}")
    patterns = {"psnr": r"PSNR .*\baverage:([0-9.]+)", "ssim": r"SSIM .*\bAll:[0-9.]+ \(([0-9.]+)\)",
                "vmaf": r"VMAF score: ([0-9.]+)"}
    found = {metric: re.search(patterns[metric], text) for metric in metrics}
    if None in found.values():
        raise ValueError(f"FFmpeg returned no {' or '.join(k for k, v in found.items() if not v)}")
    return {metric: float(match[1]) for metric, match in found.items()}


def encoded(args, case, backend, frames, metrics=("psnr",)):
    """Encode the pictures, with FFmpeg for no backend, and return bitrate and quality of the stream."""
    with tempfile.TemporaryDirectory() as folder:
        stream, sums = Path(folder) / "stream.h264", None
        if backend is None:
            text, *_ = execute(ffmpeg(case, frames, "-f", "h264", stream, executable=args.ffmpeg_encoder))
            counted(text, frames, "encodes")
        else:
            rest = ["--frames", frames, "--output", stream]
            if case.software:
                sums = Path(folder) / "checksums"
                rest += ["--checksums", sums]
            # The driver checks the times and the number of the packets.
            execute(wmedia(args, case, backend, *rest))
        return {"kbps": stream.stat().st_size * 8 * float(case.source.fps) / frames / 1000,
                **quality(case.source, stream, frames, metrics, sums, args.vmaf_step)}


def compare(ours, other, sizes=(-SIZE, SIZE)):
    """What is wrong with our stream next to that of the same encoder in FFmpeg, or nothing."""
    size, psnr = ours["kbps"] / other["kbps"] - 1, ours["psnr"] - other["psnr"]
    if not sizes[0] <= size <= sizes[1] or abs(psnr) > PSNR:
        return f"has {size:+.1%} bytes and {psnr:+.2f} dB next to FFmpeg, so the settings differ"
    return ""


def verify(args, case):
    """Encode one input with everybody and yield what is wrong."""
    # x264 is another encoder with other results. The others are the same one for both.
    other = None if case.software else encoded(args, case, None, case.source.frames)
    for backend in case.backends:
        try:
            ours = encoded(args, case, backend, case.source.frames)
            sizes = {"sizes": FREE_SIZE} if backend == "mf-software" else {}
            text = compare(ours, other, **sizes) if other else ""
        except ValueError as error:
            text = str(error)
        if text:
            yield f"{case} on {backend} {text}"


def check(args, found):
    # Consumer GPUs allow only a few sessions at once.
    with ThreadPoolExecutor(2) as pool:
        wrong = [text for texts in pool.map(lambda case: list(verify(args, case)), found) for text in texts]
    print("\n".join([*wrong, f"{len(wrong)} of {sum(len(case.backends) for case in found)} streams are wrong"]), flush=True)
    return not wrong


def run_wmedia(args, case, backend, frames, about):
    repeat = ["--repeat-input"] if case.repeat_raw(frames) else []
    text, cpu, memory = execute(wmedia(args, case, backend, "--frames", frames, *repeat))
    result = process.values(text)
    if int(result["frames"]) != frames:
        raise ValueError(f"{case}: wmedia returned {result['frames']} pictures")
    about.update({k: result.get(k, "") for k in ("gpu", "driver")})
    return {"fps": frames / float(result["seconds"]), "cpu": cpu * 1000 / frames, "memory": memory,
            "first_packet": float(result["first_packet_ms"])}


def run_ffmpeg(args, case, frames):
    text, cpu, memory = execute(ffmpeg(case, frames, "-f", "null", "-", executable=args.ffmpeg_encoder))
    counted(text, frames, "encodes")
    # Like the time of our driver, this leaves out starting the process.
    seconds = re.search(r"\brtime=([0-9.]+)", text)
    return {"fps": frames / float(seconds[1]), "cpu": cpu * 1000 / frames, "memory": memory}


def latency(args, case, backend):
    """From submitting a picture to its packet when pictures come at the frame rate, as in a live program."""
    result = process.values(execute(wmedia(args, case, backend, "--frames", case.source.frames, "--paced"))[0])
    return {f"latency_p{p}": float(result[f"latency_p{p}_ms"]) for p in (50, 95, 99)}


def longer(case, folder):
    """The same stream several times in a row. Each begins with an IDR picture and its parameter sets."""
    source = case.source
    if source.size:
        return case
    path = Path(folder) / f"{source.name}.h264"
    data = source.path.read_bytes()
    with path.open("wb") as file:
        for _ in range(REPEAT):
            file.write(data)
    return replace(case, source=replace(source, path=path, frames=source.frames * REPEAT))


def measure(args, version, case):
    """The rows of one case."""
    cpu, about = cpu_load.host(), {}
    with tempfile.TemporaryDirectory() as folder:
        # Opening a GPU takes as long as many pictures. The difference of two lengths leaves it out.
        runs = [(case, case.source.frames)]
        if not case.software:
            runs.append((longer(case, folder), case.source.frames * REPEAT))

        def side(run):
            return lambda: [cpu_load.alone(cpu, lambda r=r: run(*r)) for r in runs]

        def ours(backend):
            return side(lambda c, n: run_wmedia(args, c, backend, n, about))
        sides = {None: side(lambda c, n: run_ffmpeg(args, c, n)), **{b: ours(b) for b in case.backends}}
        samples = records.alternate(sides, args.rounds)
    rows = []
    for backend, taken in samples.items():
        # First the medians, because the CPU time to start varies.
        result, *long = map(records.middle, zip(*taken, strict=True))
        if long:
            result = records.difference(result, *long, [n for _, n in runs], ("first_packet",))
        encoder = records.OURS if backend else "ffmpeg"
        if backend:
            result |= cpu_load.alone(cpu, lambda b=backend: latency(args, case, b))
        rows += RECORDS.rows(args, version, result, protocol=case.protocol(args), **about, encoder=encoder, **case.about(),
                             backend=backend or (REFERENCE if len(case.backends) > 1 or not (case.software or case.mf)
                                                 else case.backends[0]))
    return rows


def speed(args, found):
    version = records.versions(args)
    if not check(args, found):
        raise ValueError("a wrong encoder has no speed")
    measured = []
    for case in found:
        rows = measure(args, version, case)
        measured += rows
        print(case, file=sys.stderr, flush=True)
        # What is done stays if another program disturbs the rest.
        if args.save:
            RECORDS.append(args.results, rows)
    print(table(measured))
    return True


def table(rows):
    """Markdown with our value, FFmpeg's and the ratio of the speeds."""
    lines = ["| Input | Settings | Point | Backend | fps, wmedia / FFmpeg | Ratio | CPU ms per frame | Memory MiB "
             "| Latency p50 / p95 / p99 ms | First packet ms |",
             "|---|---|---|---|---:|---:|---:|---:|---:|---:|"]
    ratios = defaultdict(list)
    for key, (ours, other) in RECORDS.points(rows).items():
        point, ratio = RECORDS.names(key), ours["fps"] / other["fps"]
        ratios[point["backend"]].append(ratio)
        delays = " / ".join(f"{ours[f'latency_p{p}']:.1f}" for p in (50, 95, 99))
        lines.append(f"| {point['input_id']} | {point['settings']} | {point['point']} | {point['backend']} "
                     f"| {ours['fps']:.0f} / {other['fps']:.0f} | {ratio:.0%} | {ours['cpu']:.2f} / {other['cpu']:.2f} "
                     f"| {ours['memory']:.0f} / {other['memory']:.0f} | {delays} | {ours['first_packet']:.0f} |")
    means = ", ".join(f"{geometric_mean(v):.0%} for {k}" for k, v in ratios.items())
    # Media Foundation names the encoder and no driver.
    cards = sorted({r["gpu"] + (f" with driver {r['driver']}" if r["driver"] else "") for r in rows if r["gpu"]})
    return "\n".join(lines) + f"\n\n{''.join(f'{card}. ' for card in cards)}Mean speed relative to FFmpeg: {means}."


def curve(row):
    """The rows with the same values are points of one curve."""
    return row["input_id"], row["input_sha256"], row["settings"], row["threads"], records.context(row)


def measure_quality(args, found):
    """Encode the software cases at all rates and compare the curves."""
    found = [case for case in found if case.software]
    if not found:
        raise ValueError("only the software encoder has a quality of its own")
    version = records.versions(args)
    old = RECORDS.read(args.results) if args.results.exists() else []
    # With a bitrate, the streams of x264 differ a little each time. One record keeps the reference fixed
    # until its version changes.
    machine = process.machine()
    known = defaultdict(set)
    for row in old:
        if row["encoder"] == "ffmpeg" and row["machine"] == machine:
            known[curve(row), row["point"]].add(row["metric"])
    jobs = []
    args.rounds = 1
    for case in found:
        key = curve(case.about() | version | {"protocol": case.protocol(args), "schema": records.SCHEMA, "rounds": "1"})
        for point in case.source.points(case.settings):
            trial = replace(case, point=point)
            jobs.append((trial, SOFTWARE))
            if not {"kbps", *QUALITY} <= known[key, point]:
                jobs.append((trial, None))

    def rows(job):
        case, backend = job
        result = encoded(args, case, backend, case.source.frames, QUALITY)
        print(case, "by", "wmedia" if backend else "x264", file=sys.stderr, flush=True)
        return RECORDS.rows(args, version, result, protocol=case.protocol(args), gpu="", driver="", encoder=records.OURS if backend else "ffmpeg",
                            backend=SOFTWARE, **case.about())
    # The results do not depend on the load. Each job uses most of the processor for part of its time.
    with ThreadPoolExecutor(3) as pool:
        measured = [row for part in pool.map(rows, jobs) for row in part]
    if args.save:
        RECORDS.append(args.results, measured)
    return report_quality(args, old + measured)


def bd_rates(args, pairs):
    """Extra bitrate for the same quality in percent, or None, for {name: (reference, candidate)}."""
    lines = [f"{name},{side},{rate},{value}" for name, curves in pairs.items()
             for side, points in enumerate(curves) for rate, value in points]
    out = subprocess.run([args.bin, "bd-rate"], input="\n".join(lines), check=True, capture_output=True, text=True).stdout
    return {name: None if value == "n/a" else float(value)
            for name, value in (line.rsplit(",", 1) for line in out.splitlines())}


def report_quality(args, rows):
    """Print the last curves next to x264 and our record before. Return whether none became worse."""
    ours, x264, versions = {}, defaultdict(dict), {}
    machine = args.machine or process.machine()
    for row in rows:
        if row["metric"] not in ("kbps", *QUALITY) or row["machine"] != machine:
            continue
        case = curve(row)
        if row["encoder"] == "ffmpeg":
            versions[case] = row["version"]
            points = x264[case, row["version"]]
        else:
            record = records.record(row)
            points = ours.setdefault(record, {}).setdefault(case, {})
        points.setdefault(row["point"], {})[row["metric"]] = float(row["value"])
    if not ours:
        raise ValueError("no quality measurements for this machine")
    *earlier, last = ours
    before = {case: (record[1], points) for record in earlier for case, points in ours[record].items()}

    def lines(points, metric):
        return [(p["kbps"], p[metric]) for p in points.values()]
    pairs = {}
    for i, (case, points) in enumerate(ours[last].items()):
        reference = x264.get((case, versions.get(case)))
        if not reference or reference.keys() != points.keys() or len(points) != 4:
            raise ValueError(f"{case[0]}: a four-point candidate and matching reference are required")
        previous = before[case][1] if case in before else {}
        if previous and previous.keys() != points.keys():
            raise ValueError(f"{case[0]}: incomplete previous quality curve")
        if any(not {"kbps", *QUALITY} <= p.keys()
               for curve_points in (points, reference, previous) for p in curve_points.values()):
            raise ValueError(f"{case[0]}: missing quality measurements")
        for metric in QUALITY:
            pairs[f"x264 {i} {metric}"] = lines(reference, metric), lines(points, metric)
            if case in before:
                pairs[f"old {i} {metric}"] = lines(previous, metric), lines(points, metric)
    rates = bd_rates(args, pairs)

    def cells(name, i):
        found = [rates.get(f"{name} {i} {metric}") for metric in QUALITY]
        return " / ".join("n/a" if v is None else f"{v:+.1f}%" for v in found), found
    out = ["| Input | Settings | Bitrate for the same PSNR / SSIM / VMAF, next to x264 | Next to our last record |",
           "|---|---|---:|---:|"]
    worse, means = [], defaultdict(list)
    for i, case in enumerate(ours[last]):
        text, found = cells("x264", i)
        means[case[2]].append(found)
        change, changes = cells("old", i) if case in before else ("", [])
        out.append(f"| {case[0]} | {case[2]} | {text} | {change} |")
        if any(v is not None and v > WORSE for v in changes):
            worse.append(f"{case[0]} for {case[2]} needs {change} since {before[case][0]}")
    print(f"{last[0]}, {last[1]}\n\n" + "\n".join(out) + "\n")
    for settings, found in means.items():
        columns = [[v for v in column if v is not None] for column in zip(*found, strict=True)]
        print(f"Mean for {settings}: " + " / ".join(f"{mean(c):+.1f}%" if c else "n/a" for c in columns))
    print(f"\n{sum(case in before for case in ours[last])} of {len(ours[last])} curves have an earlier record. {len(worse)} "
          f"need more than {WORSE}% more bitrate for the same quality.")
    print("\n".join(worse))
    return not worse


def report(args):
    names = args.input
    if args.split:
        names = selection.clips("video", args.manifest, args.split, args.input)
    if args.set:
        names = selection.stream_filter(args)
    machine = args.machine or process.machine()

    def selected(row):
        return (row["machine"] == machine and (not names or row["input_id"] in names)
                and row["settings"] in args.settings
                and (args.threads in (None, "auto") or row["threads"] == args.threads)
                and (args.slices is None or f"slices={args.slices}" in row.get("protocol", "").split("/")))

    rows = [r for r in RECORDS.read(args.results) if selected(r)]

    def wanted(kind):
        return lambda row: (selected(row) and row["metric"] not in ("kbps", *QUALITY)
                            and row["backend"].split("-")[0] == kind
                            and (row["encoder"] == "ffmpeg" or row["backend"] in args.backend))
    ok, printed = True, False
    for kind, name in ((SOFTWARE, "the software encoder"), ("nvenc", "NVENC"), ("mf", "the encoders of Windows")):
        if any(wanted(kind)(row) and row["encoder"] == records.OURS for row in rows):
            print(f"## Speed of {name}\n")
            ok &= RECORDS.report(args.results, machine, wanted(kind), table,
                                 "{input_id} for {settings} on {backend}".format_map)
            printed = True
    curves = [row for row in rows if row["metric"] in ("kbps", *QUALITY)]
    if SOFTWARE in args.backend and any(row["encoder"] == records.OURS for row in curves):
        print("## Quality of the software encoder\n")
        ok &= report_quality(args, curves)
        printed = True
    if not printed:
        raise ValueError("no matching records on this machine")
    return ok


def perform(args):
    args.backend = args.backend or list(BACKENDS if args.action == "report" else (SOFTWARE,))
    args.settings = args.settings or list(SETTINGS)
    if len(set(args.backend)) != len(args.backend) or len(set(args.settings)) != len(args.settings):
        raise ValueError("duplicate backend or mode")
    if args.slices is not None and not 1 <= args.slices <= 16:
        raise ValueError("--slices must be in 1..16")
    if args.vmaf_step < 1:
        raise ValueError("--vmaf-step must be positive")
    if args.action == "report":
        return report(args)
    if SOFTWARE not in args.backend and (args.slices is not None or args.threads is not None):
        raise ValueError("only the software encoder accepts threads and slices")
    if args.action == "quality" and args.backend != [SOFTWARE]:
        raise ValueError("only the software encoder has a quality curve")
    return {"check": check, "speed": speed, "quality": measure_quality}[args.action](args, cases(args))


# The same CLI owns product checks, benchmark records and historical evidence.
ACTIONS = {"screen": "acceptance", "accept": "acceptance", "compare": "compare_builds",
           "sweep": "tracks", "join": "join_quality", "delay": "live_delay",
           "confirm": "confirm", "score": "scorecard", "summary": "report",
           "headroom": "headroom", "delta": "quality_delta", "rusty": "rusty_tracks",
           "study": "study", "study-report": "study_report"}


def main(argv, prog):
    if argv and argv[0] in ACTIONS:
        action, *rest = argv
        module = import_module(ACTIONS[action])
        if action in ("screen", "accept"):
            return module.main(rest, f"{prog} {action}", action=action)
        return module.main(rest, f"{prog} {action}")
    parser = argparse.ArgumentParser(prog=prog, description=__doc__, epilog=(
        "H.264 product runs: screen, accept. Diagnostics: compare, sweep, rusty, study, study-report. "
        "Stages and archive analysis: join, delay, confirm, score, summary, headroom, delta. "
        "Use ACTION --help for each command."))
    driver.options(parser, quality=True, raw=True, encoded=True)
    parser.add_argument("--backend", action="append", choices=BACKENDS, help="default software")
    parser.add_argument("--mode", dest="settings", action="append", choices=SETTINGS, help="repeatable, default all")
    parser.add_argument("--threads", type=tracks.thread_count, help="workers, default auto on both sides")
    parser.add_argument("--slices", type=int, help="default one per worker up to 16")
    parser.add_argument("--ffmpeg-encoder", default="ffmpeg", help="optional separate FFmpeg with libx264")
    parser.add_argument("--vmaf-step", type=int, default=5, help="quality sampling interval, default 5")
    driver.run(parser, RESULTS, perform, argv)
