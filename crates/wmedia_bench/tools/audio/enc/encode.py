"""Check sound encoders and track their speed against libopus or FFmpeg."""
import argparse
import array
from collections import defaultdict
from concurrent.futures import ThreadPoolExecutor
import csv
import hashlib
import math
from pathlib import Path
import random
import re
from statistics import mean
import subprocess
import tempfile
from typing import NamedTuple

import _common  # noqa: F401
import corpus
from corpus_manifest import SAMPLE_RATE
import driver
import dual
import selection
import cpu_load
import ogg
import opus_reference
import process
import records
import threads

RESULTS = records.BENCH / "research/audio/enc/results.csv"
RATE = SAMPLE_RATE
# Bytes of a stereo sample as f32.
FRAME = 8
# Noise-to-mask ratios in dB from the ear model, and the percentage of disturbed frames.
NOISE = {"total": "dB", "typical": "dB", "worst5": "dB", "disturbed": "%", "transient_total": "dB",
         "transient_worst5": "dB"}
UNITS = {"realtime": "s/s", "cpu": "ms/s", "memory": "MiB", "kbps": "kbit/s", **NOISE}
RECORDS = records.Records("encoder", ("encoder", "version", "input_id", "input_sha256", "bitrate"),
                          ("input_id", "input_sha256", "bitrate"), UNITS, speed="realtime")
# How often the longer of two runs encodes the same sound.
REPEAT = 5
# Seconds of sound for a codec that is timed alone. Its thread runs for about a second.
LONG = 300
# More noise than this in dB at the same target is worse. Our streams repeat exactly.
WORSE = 0.1


class Format(NamedTuple):
    # FFmpeg's encoder that we compare with.
    reference: str
    # Samples of a packet, and those that a decoder returns before the input.
    frame: int
    priming: int
    bitrates: tuple
    speed_bitrate: int


# The encoder of Windows, which FFmpeg can call too.
MF = "aac_mf"
FORMATS = {
    "aac": Format("aac", 1024, 1024, (96_000, 128_000, 192_000), 128_000),
    "opus": Format("libopus", 960, 120, (64_000, 96_000, 128_000), 96_000),
}


class Input(NamedTuple):
    name: str
    sha: str
    path: Path

    @property
    def seconds(self):
        return self.path.stat().st_size / FRAME / RATE


def run(*args):
    return subprocess.run([str(a) for a in args], check=True, capture_output=True, text=True)


def synthetic(path):
    """Clicks on silence, then plucked strings. Both are hard for transforms."""
    rng = random.Random(1)
    n = RATE * 12
    left, right = [0.0] * n, [0.0] * n
    t = 2000
    while t < n // 2:
        pan = rng.random()
        tones = [rng.uniform(1500, 7000) for _ in range(5)]
        for i in range(1500):
            v = sum(math.sin(2 * math.pi * f * i / RATE) for f in tones) * 0.15
            v = (v + rng.uniform(-0.6, 0.6)) * math.exp(-i / 200) * 0.6
            left[t + i] += v * (1 - pan * 0.7)
            right[t + i] += v * (0.3 + pan * 0.7)
        t += rng.randint(4000, 14000)
    t = n // 2
    while t < n:
        f, pan = 110 * 2 ** (rng.randint(0, 36) / 12), rng.random()
        parts = [(2 * math.pi * f * h / RATE, h**-0.7) for h in range(1, 13) if f * h < 16000]
        for i in range(min(24000, n - t)):
            v = 0.12 * math.exp(-i / 9000) * sum(g * math.sin(w * i) for w, g in parts)
            left[t + i] += v * (1 - pan * 0.6)
            right[t + i] += v * (0.4 + pan * 0.6)
        t += rng.randint(5000, 9000)
    pcm = array.array("f")
    for pair in zip(left, right):
        pcm.extend(max(-1.0, min(1.0, v)) for v in pair)
    path.write_bytes(pcm.tobytes())


def inputs(args, folder):
    """Resolve only the requested sources. An ephemeral file can never enter history."""
    if args.file:
        found = []
        if len({path.stem for path in args.file}) != len(args.file):
            raise ValueError("file inputs need distinct names")
        for i, source in enumerate(args.file):
            path = folder / f"file-{i}.f32"
            run("ffmpeg", "-v", "error", "-t", 30, "-i", source, "-map", "0:a:0", "-ar", RATE, "-ac", 2, "-f", "f32le", path)
            found.append(Input(source.stem, corpus.digest(path), path))
        return found
    if args.input == ["synthetic"]:
        path = folder / "synthetic.f32"
        synthetic(path)
        return [Input("synthetic", corpus.digest(path), path)]
    selected = selection.clips("audio", args.manifest, args.split, args.input)
    return [Input(name, row["audio_sha256"], selection.checked_path(row, args.root, "audio"))
            for name, row in selected.items()]


def ours(args, source, bitrate, *rest):
    options = (["--application", "low-delay", "--channels", 2, "--frame-ms", 20,
                "--rate-control", "constrained", "--complexity", 10] if getattr(args, "control", None) else [])
    backend = ["--backend", "mf"] if args.backend == "mf" else []
    return [args.bin, "enc", args.format, "run", source, "--bitrate", bitrate, *backend, *options, *rest]


def theirs(args, source, bitrate, *rest):
    options = (["-application", "lowdelay", "-frame_duration", 20, "-vbr", "constrained", "-compression_level", 10]
               if args.reference == "both" else [])
    return ["ffmpeg", "-hide_banner", "-nostdin", "-nostats", "-y", "-threads", 1, "-f", "f32le", "-ar", RATE, "-ac", 2,
            "-i", source, "-c:a", args.encoder, "-b:a", bitrate, "-threads", 1, *options, *rest]


def coded(args, side, source, bitrate, folder):
    """Encode a clip and decode it with FFmpeg. Return the size of the stream in bytes and its samples."""
    stream = folder / f"{source.name}.{side}.{bitrate}.{args.format}"
    decoded = stream.with_suffix(".f32")
    opus = args.format == "opus"
    if side == records.OURS:
        run(*ours(args, source.path, bitrate, "--output", stream))
    else:
        run(*theirs(args, source.path, bitrate, "-f", "ogg" if opus else "adts", stream))
    size = stream.stat().st_size
    if opus:
        # The files differ, so only the packets count.
        data = stream.read_bytes()
        packets = ogg.read_vector(data) if side == records.OURS else ogg.read(data)
        size = sum(map(len, packets))
        if side == records.OURS:
            stream.write_bytes(ogg.write(packets))
    decoder = ["-c:a", "libopus", "-f", "ogg"] if opus else ["-f", "aac"]
    errors = run("ffmpeg", "-v", "error", "-y", *decoder, "-i", stream, "-f", "f32le", decoded).stderr
    stream.unlink()
    if errors:
        raise ValueError(f"{source.name} at {bitrate} by {side} does not decode cleanly: {errors.strip()[-300:]}")
    return size, decoded


def problem(args, source, bitrate, folder):
    """Return what is wrong with our stream, or nothing."""
    form = FORMATS[args.format]
    try:
        if getattr(args, "control", None):
            # For the native speed comparison check the raw packets and final ranges directly.
            stream = folder / f"{source.name}.{bitrate}.opus"
            run(*ours(args, source.path, bitrate, "--output", stream))
            result = process.values(run(*args.control, "dec", stream, 2, 1).stdout)
            samples = int(result["samples"])
            stream.unlink()
        else:
            _, decoded = coded(args, records.OURS, source, bitrate, folder)
            samples = decoded.stat().st_size // FRAME
            decoded.unlink()
    except ValueError as e:
        return str(e)
    more = samples - source.path.stat().st_size // FRAME - form.priming
    # The last packet is filled up with silence.
    return "" if 0 <= more < form.frame else f"{source.name} at {bitrate} decodes to {more} samples more than the input"


def check(args, found, folder):
    jobs = [(source, bitrate) for source in found for bitrate in args.bitrate]
    with ThreadPoolExecutor(args.jobs) as pool:
        bad = [text for text in pool.map(lambda job: problem(args, *job, folder), jobs) if text]
    print("\n".join([*bad, f"{len(bad)} of {len(jobs)} streams are wrong"]), flush=True)
    return not bad


def run_wmedia(args, source, seconds):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(ours(args, source, args.bitrate[0]), log)
        log.seek(0)
        result = process.values(log.read())
    if args.reference != "ffmpeg":
        if int(result["lookahead"]) != 120:
            raise ValueError("unexpected Opus lookahead")
        return opus_reference.metrics(result | {"samples": source.stat().st_size // FRAME}, seconds, cpu, memory,
                                      encode=True)
    # Next to a fast codec, reading the file would count too much.
    spent = float(result["codec_seconds" if args.format == "opus" else "seconds"])
    return {"realtime": seconds / spent, "cpu": cpu * 1000 / seconds, "memory": memory}


def run_ffmpeg(args, source, seconds):
    # The named thread excludes muxing. Keep the packets for a count and actual payload rate.
    output = source.with_suffix(".ogg")
    container = ["ogg", output] if args.reference == "both" else ["null", "-"]
    cmd = theirs(args, source, args.bitrate[0], "-benchmark", "-f", *container)
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        if args.format == "opus":
            spent, cpu, memory = threads.timed(cmd, log, f"enc0:0:{args.encoder}")
        else:
            _, cpu, memory = process.timed(cmd, log)
            log.seek(0)
            # Like the time of our driver, this leaves out starting the process.
            spent = float(re.search(r"\brtime=([0-9.]+)", log.read())[1])
    if args.reference == "both":
        packets = ogg.read(output.read_bytes())
        output.unlink()
        if any(ogg.samples(packet) != 960 for packet in packets):
            raise ValueError("FFmpeg used a different Opus packet duration")
        return opus_reference.metrics(dict(samples=round(seconds * RATE), packets=len(packets),
                                           bytes=sum(map(len, packets)), codec_seconds=spent),
                                      seconds, cpu, memory, encode=True)
    return {"realtime": seconds / spent, "cpu": cpu * 1000 / seconds, "memory": memory}


SIDES = {records.OURS: run_wmedia, "ffmpeg": run_ffmpeg}


def lengths(args, seconds):
    """How often each run repeats the sound."""
    if args.format == "opus":
        return [math.ceil(LONG / seconds)]
    # The difference of two lengths leaves out the time to start.
    return [1, REPEAT]


def speed(args, folder):
    version = opus_reference.prepare(args)
    if args.format == "opus" and args.reference != "libopus":
        threads.clock()
    found = inputs(args, folder)
    if not check(args, found, folder):
        raise ValueError("a wrong encoder has no speed")
    if args.reference == "both":
        rows = []
        for source in found:
            rows.extend(speed_point(args, folder, [source], version))
            print(f"{source.name} complete", flush=True)
        return dual.finish(args, RECORDS, rows, "libopus")
    rows = speed_point(args, folder, found, version)
    if args.save:
        RECORDS.append(args.results, rows)
    print(speed_table(rows))
    return True


def speed_point(args, folder, found, version):
    name_list = "+".join(source.name for source in found)
    data = b"".join(source.path.read_bytes() for source in found)
    sha = hashlib.sha256(data).hexdigest()
    runs = []
    for count in lengths(args, len(data) / FRAME / RATE):
        path = folder / f"{count}.f32"
        with path.open("wb") as file:
            for _ in range(count):
                file.write(data)
        runs.append((path, len(data) * count / FRAME / RATE))
    cpu = cpu_load.host()

    def side(measure):
        return lambda: [cpu_load.alone(cpu, lambda r=r: measure(args, *r)) for r in runs]
    controls = {records.OURS: SIDES[records.OURS] if args.reference == "ffmpeg" else run_wmedia}
    if args.reference != "ffmpeg":
        controls["libopus"] = opus_reference.encode
    if args.reference != "libopus":
        controls["ffmpeg"] = SIDES["ffmpeg"]
    samples = dual.trials({name: side(measure) for name, measure in controls.items()}, args.rounds)
    rows = []
    for name, taken in samples.items():
        result, *longer = map(records.middle, zip(*taken, strict=True))
        if longer:
            # The time to start weighs more for the faster program.
            result = records.difference(result, *longer, [seconds for _, seconds in runs], speed="realtime")
        rows += RECORDS.rows(args, version, result, encoder=name, input_id=name_list, input_sha256=sha,
                             bitrate=str(args.bitrate[0]),
                             protocol=opus_reference.protocol(args, args.encoder, "stereo", RATE, count))
    return rows


def speed_table(rows):
    reference = opus_reference.label(rows)
    direct = opus_reference.direct(rows)
    lines = [f"| Input | Target | Times real time, wmedia / {reference} | Ratio | CPU ms per second of sound | Memory MiB |"
             + (" Payload kbit/s |" if direct else ""), "|---|---:|---:|---:|---:|---:|" + ("---:|" if direct else "")]
    for key, (own, other) in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        ratio = own["realtime"] / other["realtime"]
        relative = f"{ratio:.1%}" if direct else f"{ratio:.0%}"
        lines.append(f"| {point['input_id']} | {int(point['bitrate']) // 1000} "
                     f"| {own['realtime']:.0f} / {other['realtime']:.0f} | {relative} "
                     f"| {own['cpu']:.1f} / {other['cpu']:.1f} | {own['memory']:.0f} / {other['memory']:.0f} |"
                     + (f" {own['kbps']:.2f} / {other['kbps']:.2f} |" if direct else ""))
    return "\n".join(lines)


def noise(args, side, source, bitrate, folder):
    """What the ear model hears of the coding noise."""
    size, decoded = coded(args, side, source, bitrate, folder)
    line = run(args.ear, source.path, RATE, 2, decoded).stdout.splitlines()[1]
    # The path can contain commas.
    delay, *values = line.rsplit(",", len(NOISE) + 1)[1:]
    priming = FORMATS[args.format].priming
    if side == records.OURS and int(delay) != priming:
        raise ValueError(f"{source.name} at {bitrate} comes {delay} samples late instead of {priming}")
    kbps = size * 8 / source.seconds / 1000
    decoded.unlink()
    return {"kbps": kbps, **dict(zip(NOISE, map(float, values), strict=True))}


def quality(args, found, folder):
    version = records.versions(args)
    if not check(args, found, folder):
        raise ValueError("a wrong encoder cannot be scored")
    protocol = f"{args.format}/{args.encoder}/stereo/{RATE}/ear={corpus.digest(args.ear)}"
    jobs = [(side, source, bitrate) for bitrate in args.bitrate for source in found for side in SIDES]
    rows = []
    args.rounds = 1
    with ThreadPoolExecutor(args.jobs) as pool:
        for (side, source, bitrate), result in zip(jobs, pool.map(lambda job: noise(args, *job, folder), jobs), strict=True):
            rows += RECORDS.rows(args, version, result, encoder=side, input_id=source.name, input_sha256=source.sha,
                                 bitrate=str(bitrate), protocol=protocol)
    if args.save:
        RECORDS.append(args.results, rows)
    print(noise_table(rows))
    if args.csv:
        with args.csv.open("x", newline="", encoding="utf-8") as file:
            writer = csv.DictWriter(file, RECORDS.fields, lineterminator="\n")
            writer.writeheader()
            writer.writerows(rows)
    return True


def noise_table(rows):
    """Means over the inputs, then the usual frame of each."""
    points = defaultdict(list)
    for key, sides in RECORDS.points(rows).items():
        point = RECORDS.names(key)
        points[int(point["bitrate"])].append((point["input_id"], *sides))
    lines = ["| Target | Encoder | kbit/s | Total | Typical | Worst 5% | Disturbed | Transients | Transients, worst 5% |",
             "|---:|---|---:|---:|---:|---:|---:|---:|---:|"]
    for bitrate, inputs_ in sorted(points.items()):
        for name, i in (("wmedia", 1), ("FFmpeg", 2)):
            average = {k: mean(p[i][k] for p in inputs_) for k in ("kbps", *NOISE)}
            cells = " | ".join(f"{average[k]:.1f}%" if unit == "%" else f"{average[k]:.2f}" for k, unit in NOISE.items())
            lines.append(f"| {bitrate // 1000} | {name} | {average['kbps']:.1f} | {cells} |")
    names = sorted({name for values in points.values() for name, *_ in values})
    lines += ["", "| Typical, wmedia / FFmpeg | " + " | ".join(str(b // 1000) for b in sorted(points)) + " |",
              "|---|" + "---:|" * len(points)]
    for name in names:
        cells = [next((f"{a['typical']:.1f} / {b['typical']:.1f}" for n, a, b in points[bitrate] if n == name), "–")
                 for bitrate in sorted(points)]
        lines.append(f"| {name} | " + " | ".join(cells) + " |")
    return "\n".join(lines)


def noisier(before, after, describe):
    """Inputs with more noise than in the record before."""
    for key in after.keys() & before.keys():
        commit, (old, _) = before[key]
        new = after[key][0]
        for metric in (m for m, unit in NOISE.items() if unit == "dB"):
            # Nothing beyond the two digits that the ear model prints.
            if round(new[metric] - old[metric], 2) > WORSE:
                yield f"{describe(RECORDS.names(key))}: {metric} rose from {old[metric]} dB at {commit} to {new[metric]} dB"


def report(args):
    """The last records of speed and quality."""
    machine = args.machine or process.machine()
    names = args.input
    if args.split:
        names = list(selection.clips("audio", args.manifest, args.split, names))

    def selected(row):
        # The archive has only AAC and does not name it.
        form, encoder, *_ = row.get("protocol", "aac/aac").split("/")
        return (row["machine"] == machine and form == args.format
                and (encoder == MF) == (args.backend == "mf")
                and (not names or row["input_id"] in names or set(row["input_id"].split("+")) == set(names))
                and (not args.bitrate or int(row["bitrate"]) in args.bitrate))

    rows = [row for row in RECORDS.read(args.results) if selected(row)]
    if not rows:
        raise ValueError("no matching records on this machine")
    dual_speed = args.reference == "both" and any(opus_reference.matches(args, row) for row in rows)
    if args.reference == "both" and not dual_speed and args.require_target:
        raise ValueError("no matching dual records on this machine")
    ok, shown = True, False
    if dual_speed:
        print("## Speed\n")
        ok = dual.report(args, RECORDS, "libopus", lambda r: selected(r) and opus_reference.matches(args, r), names)
        shown = True
    for title, table, speed_only, rest in (
            ("Speed", speed_table, True, {"limit": opus_reference.limit(args)}),
            ("Noise-to-mask ratios in dB, lower is better", noise_table, False,
             {"changes": noisier, "limit": f"increases of more than {WORSE} dB"})):
        if speed_only and args.reference == "both":
            continue
        def wanted(row, speed=speed_only):
            is_speed = (row["metric"] in ("realtime", "cpu", "memory")
                        or row.get("protocol", "").startswith(("opus/direct/", "opus/both/")))
            return selected(row) and is_speed == speed and (not speed or opus_reference.matches(args, row))
        if any(map(wanted, rows)):
            shown = True
            print(f"## {title}\n")
            ok &= RECORDS.report(args.results, machine, wanted, table, "{input_id} at {bitrate}".format_map, **rest)
            print()
    if not shown:
        raise ValueError(f"no matching records for {args.reference} on this machine")
    return ok


def perform(args):
    opus_reference.validate(args)
    if args.action == "speed" and args.reference != "ffmpeg" and args.encoder:
        raise ValueError("--encoder selects an FFmpeg encoder. Use --reference ffmpeg")
    if args.file and (args.input or args.split or args.save or args.action == "report"):
        raise ValueError("--file is for standalone local trials only")
    if "synthetic" in (args.input or ()) and (args.split or len(args.input) != 1):
        raise ValueError("use --input synthetic by itself")
    reference = MF if args.backend == "mf" else FORMATS[args.format].reference
    args.encoder = args.encoder or reference
    if args.save and args.encoder != reference:
        raise ValueError(f"use {reference} of FFmpeg to save records")
    if args.csv and args.action != "quality" and args.reference != "both":
        raise ValueError("--csv applies to quality and dual speed only")
    if args.csv and (args.csv.exists() or (args.save and args.csv.resolve() == args.results.resolve())):
        raise ValueError("choose a new --csv path separate from the history")
    if args.jobs < 1 or (args.bitrate and min(args.bitrate) < 1):
        raise ValueError("--jobs and --bitrate must be positive")
    if args.bitrate and len(args.bitrate) != len(set(args.bitrate)):
        raise ValueError("duplicate --bitrate")
    if args.action == "report":
        return report(args)
    with tempfile.TemporaryDirectory() as name:
        folder = Path(name)
        if args.action == "speed":
            args.bitrate = args.bitrate or [FORMATS[args.format].speed_bitrate]
            if len(args.bitrate) != 1:
                raise ValueError("select one bitrate per speed run")
            return speed(args, folder)
        args.bitrate = args.bitrate or list(FORMATS[args.format].bitrates)
        return {"check": check, "quality": quality}[args.action](args, inputs(args, folder), folder)


def main(argv, prog, form):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, quality=True, raw=True)
    opus_reference.options(parser, form)
    parser.set_defaults(format=form, backend="software")
    if form == "aac":
        parser.add_argument("--backend", choices=("software", "mf"),
                            help="our encoder by default, or that of Windows next to FFmpeg's aac_mf")
    parser.add_argument("--file", type=Path, action="append", help="first 30 seconds of a local file, repeatable")
    parser.add_argument("--bitrate", type=int, action="append", help="bits/s, repeatable except for speed")
    parser.add_argument("--encoder", help=f"encoder of FFmpeg, by default {FORMATS[form].reference}, or aac_mf for Windows")
    parser.add_argument("--ear", type=Path, default=process.binary("examples/audio_quality"))
    parser.add_argument("--jobs", type=int, default=max(1, process.available_cpus() // 2))
    parser.add_argument("--csv", type=Path, help="write a new local CSV for quality or dual speed")
    driver.run(parser, RESULTS, perform, argv)
