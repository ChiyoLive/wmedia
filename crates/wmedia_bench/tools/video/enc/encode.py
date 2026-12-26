"""Check encoders, time them against FFmpeg and follow the results. See the bench README."""
import argparse
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
from dataclasses import dataclass
import os
from pathlib import Path
import re
from statistics import geometric_mean, mean
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
from corpus_manifest import DEFAULT, load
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
BACKENDS = (SOFTWARE, "nvenc-d3d12", "nvenc-d3d11")
SETTINGS = ("zero", "live", "recording")
FPS = 60
FRAMES = 480
# Same quality, more bits: how many percent count as worse.
WORSE = 1

# NVENC. Encoded pictures stay on the GPU between the decoder and the encoder. The clip starts in CPU memory.
STREAMS = ("bunny-60", "minetest-60")
GPU_CLIPS = ("freedoom-long",)
REFERENCE = "nvenc-d3d11"
QP = "qp=28"
# What the settings of our driver mean to FFmpeg. It would give each picture type its own QP.
NVENC = ["-c:v", "h264_nvenc", "-preset", "p4", "-profile:v", "high", "-g", 120, "-rc", "constqp", "-qp", 28,
         "-i_qfactor", 1, "-i_qoffset", 0, "-b_qfactor", 1, "-b_qoffset", 0]
GPU_SETTINGS = {"live": ["-tune", "ll", "-bf", 0], "recording": ["-tune", "hq", "-bf", 2]}
# How many times as long the longer of two runs is.
REPEAT = 5
# Same settings, same work: how far our stream may be from FFmpeg's.
SIZE = 0.01
PSNR = 0.1

# The software encoder with the presets of the library. A game, a stage, a composed live program and a 720p game.
CLIPS = ("freedoom-long", "cdef-dance-long", "shaka-apex-long", "mini-metro-long")
CLIP_FRAMES = 960
THREADS = 8
X264 = {"zero": ["-preset", "veryfast", "-tune", "zerolatency", "-g", 2 * FPS],
        "live": ["-preset", "veryfast", "-g", 2 * FPS],
        "recording": ["-preset", "medium", "-g", 4 * FPS]}
# Mbit/s at 720p. Larger pictures get twice as much.
RATES = (1, 2, 4, 8)
CRFS = (22, 27, 32, 37)
# Every fourth picture could always be the same type, because both encoders use up to three B pictures.
VMAF = "libvmaf=n_threads=4:n_subsample=5"
# Old quality records can pair different pictures at a rounded timestamp.
# Keep them in the log, but never use one as a reference or a previous run.
QUALITY_VERSION = "+frame-index"


@dataclass(frozen=True)
class Input:
    name: str
    sha: str
    path: Path
    size: str = ""  # Of raw pictures, blank for a stream

    def source(self):
        """Input options of FFmpeg."""
        if not self.size:
            return ["-i", self.path]
        return ["-stream_loop", -1, "-f", "rawvideo", "-pix_fmt", "yuv420p", "-s", self.size, "-r", FPS, "-i", self.path]

    def points(self, settings):
        """Rates of the software encoder from the lowest quality to the highest, or the other way round."""
        if settings == "recording":
            return [f"crf={crf}" for crf in CRFS]
        scale = 1 if int(self.size.split("x")[1]) <= 720 else 2
        return [f"bitrate={rate * scale * 1_000_000}" for rate in RATES]


@dataclass(frozen=True)
class Case:
    """What wmedia and FFmpeg encode in the same way."""
    source: Input
    settings: str
    point: str
    backends: tuple  # Of ours

    @property
    def software(self):
        return self.backends == (SOFTWARE,)

    @property
    def threads(self):
        return THREADS if self.software else ""

    def about(self):
        return {"input_id": self.source.name, "input_sha256": self.source.sha, "settings": self.settings,
                "point": self.point, "threads": str(self.threads)}

    def __str__(self):
        return f"{self.source.name} for {self.settings} at {self.point}"


def inputs(args):
    """The inputs by name, from the locked tables."""
    locked = streams.pinned()
    found = {name: Input(name, locked[name]["stream_sha256"], streams.stream_path(locked[name], args.root))
             for name in STREAMS}
    clips = load(DEFAULT.with_suffix(".lock.csv"), locked=True)
    corpus.check_pair(load(DEFAULT), clips)
    return found | {name: Input(name, clips[name]["pixel_sha256"], corpus.clip_path(clips[name], args.root),
                                "{width}x{height}".format(**clips[name])) for name in CLIPS}


def cases(args):
    """What the options select. The software encoder has one case per input and settings here, NVENC too."""
    found, sources = [], inputs(args)
    for name, source in sources.items():
        if args.input and name not in args.input:
            continue
        gpus = tuple(b for b in args.backend if b != SOFTWARE
                     # NVENC takes pictures in CPU memory only through Direct3D 11.
                     and (not source.size or b == "nvenc-d3d11"))
        for settings in args.settings:
            if name in CLIPS and SOFTWARE in args.backend:
                # Third of the bitrates, second of the qualities: both are usual.
                point = source.points(settings)[1 if settings == "recording" else 2]
                found.append(Case(source, settings, point, (SOFTWARE,)))
            if name in (*STREAMS, *GPU_CLIPS) and gpus and settings in GPU_SETTINGS:
                found.append(Case(source, settings, QP, gpus))
    if not found:
        raise ValueError("no input fits these options")
    return found


def ready(source):
    if not source.path.exists():
        tool = "corpus.py sync --clip" if source.size else "streams.py sync --stream"
        raise ValueError(f"{source.name} is missing. Run tools/common/{tool} {source.name}")


def wmedia(args, case, backend, *rest):
    source, (kind, value) = case.source, case.point.split("=")
    size = ["--size", source.size] if source.size else []
    threads = ["--threads", case.threads] if case.software else []
    return [args.bin, "enc", "h264", "run", source.path, *size, "--backend", backend, "--settings", case.settings,
            f"--{kind}", value, *threads, "--fps", FPS, *rest]


def ffmpeg(case, frames, *output):
    if case.software:
        hardware, (kind, value) = [], case.point.split("=")
        rate = ["-crf", value] if kind == "crf" else ["-b:v", value, "-maxrate", value, "-bufsize", value]
        codec = ["-c:v", "libx264", "-profile:v", "high", "-threads:v", case.threads, *X264[case.settings], *rate]
    else:
        hardware = [] if case.source.size else ["-hwaccel", "d3d11va", "-hwaccel_output_format", "d3d11"]
        codec = [*NVENC, *GPU_SETTINGS[case.settings]]
    return ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-y", "-benchmark", *hardware, *case.source.source(),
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


def values(text):
    """The key=value lines of the driver."""
    return dict(line.split("=", 1) for line in text.splitlines() if re.match(r"[a-z0-9_]+=", line))


def counted(text, frames, what):
    """Fail unless FFmpeg reports all pictures."""
    found = re.findall(r"\bframe=\s*(\d+)", text)
    if not found or int(found[-1]) != frames:
        raise ValueError(f"FFmpeg {what} {found[-1] if found else 'no'} pictures instead of {frames}")


def quality(source, stream, frames, metrics=("psnr",), checksums=None):
    """Quality of the coded pictures. Fails if FFmpeg cannot decode all of them, or not to what our encoder has."""
    # Raw H.264 and I420 can start with different time bases. Dividing
    # by FPS and TB can truncate one side a tick early (e.g. picture 23).
    timeline = f"settb=1/{FPS},setpts=N"
    filters = {"psnr": "psnr", "ssim": "ssim", "vmaf": VMAF}
    count, n = len(metrics) + bool(checksums), range(len(metrics))
    graph = [f"[0:v]{timeline},split={count}{''.join(f'[a{i}]' for i in range(count))}",
             f"[1:v]trim=end_frame={frames},{timeline},split={len(metrics)}{''.join(f'[b{i}]' for i in n)}",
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
            text, *_ = execute(ffmpeg(case, frames, "-f", "h264", stream))
            counted(text, frames, "encodes")
        else:
            rest = ["--frames", frames, "--output", stream]
            if case.software:
                sums = Path(folder) / "checksums"
                rest += ["--checksums", sums]
            # The driver checks the times and the number of the packets.
            execute(wmedia(args, case, backend, *rest))
        return {"kbps": stream.stat().st_size * 8 * FPS / frames / 1000,
                **quality(case.source, stream, frames, metrics, sums)}


def compare(ours, other):
    """What is wrong with our NVENC stream next to that of the reference, or nothing."""
    size, psnr = ours["kbps"] / other["kbps"] - 1, ours["psnr"] - other["psnr"]
    if abs(size) > SIZE or abs(psnr) > PSNR:
        return f"has {size:+.1%} bytes and {psnr:+.2f} dB next to FFmpeg, so the settings differ"
    return ""


def verify(args, case):
    """Encode one input with everybody and yield what is wrong."""
    # x264 is another encoder with other results. NVENC is the same one for both.
    other = None if case.software else encoded(args, case, None, FRAMES)
    for backend in case.backends:
        try:
            ours = encoded(args, case, backend, FRAMES)
            text = compare(ours, other) if other else ""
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
    text, cpu, memory = execute(wmedia(args, case, backend, "--frames", frames))
    result = values(text)
    if int(result["frames"]) != frames:
        raise ValueError(f"{case}: wmedia returned {result['frames']} pictures")
    about.update({k: result.get(k, "") for k in ("gpu", "driver")})
    return {"fps": frames / float(result["seconds"]), "cpu": cpu * 1000 / frames, "memory": memory,
            "first_packet": float(result["first_packet_ms"])}


def run_ffmpeg(case, frames):
    text, cpu, memory = execute(ffmpeg(case, frames, "-f", "null", "-"))
    counted(text, frames, "encodes")
    # Like the time of our driver, this leaves out starting the process.
    seconds = re.search(r"\brtime=([0-9.]+)", text)
    return {"fps": frames / float(seconds[1]), "cpu": cpu * 1000 / frames, "memory": memory}


def latency(args, case, backend):
    """From submitting a picture to its packet when pictures come at the frame rate, as in a live program."""
    result = values(execute(wmedia(args, case, backend, "--frames", FRAMES, "--paced"))[0])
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
    return Case(Input(source.name, source.sha, path), case.settings, case.point, case.backends)


def measure(args, version, case):
    """The rows of one case."""
    cpu, about = cpu_load.host(), {}
    with tempfile.TemporaryDirectory() as folder:
        # Opening a GPU takes as long as many pictures. The difference of two lengths leaves it out.
        runs = ([(case, CLIP_FRAMES)] if case.software
                else [(case, FRAMES), (longer(case, folder), FRAMES * REPEAT)])

        def side(run):
            return lambda: [cpu_load.alone(cpu, lambda r=r: run(*r)) for r in runs]

        def ours(backend):
            return side(lambda c, n: run_wmedia(args, c, backend, n, about))
        sides = {None: side(run_ffmpeg), **{b: ours(b) for b in case.backends}}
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
        rows += RECORDS.rows(args, version, result, **about, encoder=encoder, **case.about(),
                             backend=backend or (SOFTWARE if case.software else REFERENCE))
    return rows


def speed(args, found):
    version = records.versions(args.save)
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
    cards = sorted({f"{r['gpu']} with driver {r['driver']}" for r in rows if r["gpu"]})
    return "\n".join(lines) + f"\n\n{''.join(f'{card}. ' for card in cards)}Mean speed relative to FFmpeg: {means}."


def curve(row):
    """The rows with the same values are points of one curve."""
    return row["input_id"], row["input_sha256"], row["settings"], row["threads"]


def quality_rows(rows):
    """Keep only curves measured on the same picture timeline."""
    return [r for r in rows if r["metric"] in ("kbps", *QUALITY) and r["version"].endswith(QUALITY_VERSION)]


def measure_quality(args, found):
    """Encode the software cases at all rates and compare the curves."""
    found = [case for case in found if case.software]
    if not found:
        raise ValueError("only the software encoder has a quality of its own")
    version = records.versions(args.save)
    old = quality_rows(RECORDS.read(args.results)) if args.results.exists() else []
    # With a bitrate, the streams of x264 differ a little each time. One record keeps the reference fixed
    # until its version changes.
    known = {(curve(r), r["point"]) for r in old
             if r["encoder"] == "ffmpeg" and r["metric"] == "vmaf"
             and r["version"] == version["ffmpeg"] + QUALITY_VERSION and r["machine"] == process.machine()}
    jobs = []
    for case in found:
        for point in case.source.points(case.settings):
            case = Case(case.source, case.settings, point, case.backends)
            jobs += [(case, SOFTWARE)] + [(case, None)] * ((curve(case.about()), point) not in known)
    args.rounds = 1

    def rows(job):
        case, backend = job
        result = encoded(args, case, backend, CLIP_FRAMES, QUALITY)
        print(case, "by", "wmedia" if backend else "x264", file=sys.stderr, flush=True)
        measured = RECORDS.rows(args, version, result, gpu="", driver="", encoder=records.OURS if backend else "ffmpeg",
                                backend=SOFTWARE, **case.about())
        for row in measured:
            row["version"] += QUALITY_VERSION
        return measured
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
    for row in rows:
        if row["machine"] != (args.machine or process.machine()):
            continue
        case = curve(row)
        if row["encoder"] == "ffmpeg":
            versions[case] = row["version"]
            points = x264[case, row["version"]]
        else:
            record = tuple(row[k] for k in records.RECORD)
            points = ours.setdefault(record, {}).setdefault(case, {})
        points.setdefault(row["point"], {})[row["metric"]] = float(row["value"])
    *earlier, last = ours
    before = {case: (record[1], points) for record in earlier for case, points in ours[record].items()}

    def lines(points, metric):
        return [(p["kbps"], p[metric]) for p in points.values()]
    pairs = {}
    for i, (case, points) in enumerate(ours[last].items()):
        for metric in QUALITY:
            pairs[f"x264 {i} {metric}"] = lines(x264[case, versions[case]], metric), lines(points, metric)
            if case in before:
                pairs[f"old {i} {metric}"] = lines(before[case][1], metric), lines(points, metric)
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


def report(args, found):
    rows = RECORDS.read(args.results)
    names = {(case.source.name, case.settings) for case in found}
    machine = args.machine or process.machine()

    def wanted(software):
        return lambda row: ((row["input_id"], row["settings"]) in names
                            and row["metric"] not in ("kbps", *QUALITY) and bool(row["gpu"]) != software
                            and (row["encoder"] == "ffmpeg" or row["backend"] in args.backend))
    ok, printed = True, False
    for software in (True, False):
        if any(wanted(software)(row) and row["machine"] == machine and row["encoder"] == records.OURS for row in rows):
            print(f"## Speed of {'the software encoder' if software else 'NVENC'}\n")
            ok &= RECORDS.report(args.results, args.machine, wanted(software), table, "{input_id} for {settings} on {backend}"
                                 .format_map)
            printed = True
    if SOFTWARE in args.backend:
        selected = [row for row in rows if row["machine"] == machine and (row["input_id"], row["settings"]) in names]
        curves = quality_rows(selected)
        if any(row["encoder"] == records.OURS for row in curves):
            print("## Quality of the software encoder\n")
            ok &= report_quality(args, curves)
            printed = True
        elif any(row["metric"] in QUALITY for row in selected):
            message = "Old quality records can compare different pictures. Run encode.py quality --save again."
            if not printed:
                raise ValueError(message)
            print(message)
    if not printed:
        raise ValueError("no records of this machine")
    return ok


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("check", "speed", "quality", "report"))
    parser.add_argument("--root", type=Path, default=corpus.cache_root(),
                        help="cache directory (default: WMEDIA_CORPUS_DIR or ~/.cache/wmedia/corpus)")
    parser.add_argument("--bin", type=Path, default=Path("target/release/wmedia_bench" + (".exe" if os.name == "nt" else "")),
                        help="release build with the rayon feature")
    parser.add_argument("--input", action="append", choices=(*STREAMS, *CLIPS), help="only these inputs")
    parser.add_argument("--backend", action="append", choices=BACKENDS,
                        help="who encodes, by default all that this system has")
    parser.add_argument("--settings", action="append", choices=SETTINGS, help="how to encode, by default all")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--save", action="store_true", help="speed and quality: append to the results")
    parser.add_argument("--results", type=Path, default=RESULTS)
    parser.add_argument("--machine", help="report: name of the processor if not this one")
    args = parser.parse_args()
    args.root, args.bin = args.root.expanduser(), args.bin.resolve()
    args.backend = args.backend or list(BACKENDS if os.name == "nt" or args.action == "report" else BACKENDS[:1])
    args.settings = args.settings or list(SETTINGS)
    if args.rounds < 1:
        parser.error("--rounds must be positive")
    try:
        found = cases(args)
        if args.action != "report":
            for case in found:
                ready(case.source)
        ok = {"check": check, "speed": speed, "quality": measure_quality, "report": report}[args.action](args, found)
    except (OSError, ValueError, cpu_load.BusyHost, subprocess.CalledProcessError) as e:
        sys.exit(str(e))
    sys.exit(not ok)


if __name__ == "__main__":
    main()
