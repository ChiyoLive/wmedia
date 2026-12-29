"""Check sound decoders and track their speed against libopus or FFmpeg."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import math
from pathlib import Path
import re
from statistics import geometric_mean
import subprocess
import tempfile

import _common  # noqa: F401
import aac
import cpu_load
import driver
import dual
import ogg
import opus_reference
import process
import records
import selection
import streams
import threads

RESULTS = records.BENCH / "research/audio/dec/results.csv"
UNITS = {"realtime": "s/s", "cpu": "ms/s", "memory": "MiB"}
RECORDS = records.Records("decoder", ("decoder", "version", "stream_id", "stream_sha256"),
                          ("stream_id", "stream_sha256"), UNITS, speed="realtime")
# FFmpeg's decoder that we compare with.
REFERENCE = {"opus": "libopus", "aac": "aac"}
# Seconds of sound. The decoder runs for about a second.
LONG = 300
# Steps of 16 bits by which a sample may differ from the right one, by channels. The right output for mono is
# the average of two rounded sides.
LIMITS = {1: 2, 2: 1}
# The same for AAC with the root mean square, which counts for each channel. Both are the limits of ISO/IEC 14496-4
# for full accuracy.
AAC_LIMIT, AAC_RMS = 2, 1 / math.sqrt(12)
# Here 4 of 1504 frames depend on how the decoder of the suite rounds.
AAC_LIMITS = {"al_sbr_cm_96_5": 2.5}
# These ask the decoder for random noise, so only the energy counts, by octaves and in dB. No two decoders agree on
# more, and the last one filters the noise so strongly that single samples can be far apart.
NOISE = ("al18_", "al19_", "minetest-aac-44k")
NOISE_DB = 0.1
# Who decodes and how its history is marked. FFmpeg cannot call the decoder of Windows, so its own one stands next to
# both.
BACKENDS = {"software": "", "mf": "/mf"}
# Windows takes no layout from a program description and at most six channels.
REFUSED = "this codec of Windows does not support"
# Samples that the right outputs of some streams leave out at the start.
DELAY = (0, 2 * aac.FRAME)
# The decoder of Windows is less exact with some SBR streams and with a stream that begins in the middle of a file.
MF_SNR = {"al_sbr_sr_": 32, "openarena-aac-48k": 50}


def wmedia(args, command, *rest):
    backend = ["--backend", args.backend] if args.backend != "software" else []
    return list(map(str, [args.bin, "dec", args.format, command, *backend, *rest]))


def wrong_aac(row, result, backend="software"):
    if int(result["samples"]) - int(result["missing"]) != int(row["frames"]) or int(result["missing"]) not in DELAY:
        return f"gives {result['samples']} samples for {row['frames']}"
    if row["stream_id"].startswith(NOISE):
        return "" if float(result["bands_db"]) <= NOISE_DB else f"has noise that is {result['bands_db']} dB off"
    limit = AAC_LIMITS.get(row["stream_id"], AAC_LIMIT)
    if backend == "mf":
        for name, snr in MF_SNR.items():
            if row["stream_id"].startswith(name) and float(result["snr_db"]) >= snr:
                return ""
    if not (float(result["largest"]) <= limit and float(result["rms"]) <= AAC_RMS):
        return (f"differs by up to {result['largest']} steps of 16 bits, RMS {result['rms']}, "
                f"SNR {result['snr_db']} dB")
    return ""


def wrong_opus(row, result, channels):
    if result["samples"] != row["frames"]:
        return f"gives {result['samples']} samples instead of {row['frames']}"
    if not float(result["largest"]) <= LIMITS[channels]:
        return f"differs by up to {result['largest']} steps of 16 bits, SNR {result['snr_db']} dB"
    return ""


def right_output(args, row, channels, folder):
    """The file from the suite, or what FFmpeg decodes if there is none."""
    if output := streams.output_paths(row, args.root).get(channels):
        return output[0]
    source, out = folder / "stream", folder / "output"
    container(args.format, streams.stream_path(row, args.root).read_bytes(), 1, source)
    subprocess.run(["ffmpeg", "-v", "error", "-xerror", "-nostdin", "-c:a", REFERENCE[args.format], "-i", source,
                    "-c:a", "pcm_s24le", "-f", "s24le", out], check=True)
    return out


def problem(args, row, channels):
    """Decode once and compare all samples. Return what is wrong, an empty text, or None if Windows refuses it."""
    with tempfile.TemporaryDirectory() as folder:
        verify = ["--check-final-range"] if row.get("provider") == "opus" else []
        cmd = wmedia(args, "compare", *verify, streams.stream_path(row, args.root),
                     right_output(args, row, channels, Path(folder)), *(["--channels", channels] if channels else []))
        done = subprocess.run(cmd, capture_output=True, text=True)
    if done.returncode:
        if args.backend == "mf" and REFUSED in done.stderr:
            return None
        return f"failed: {done.stderr.strip()[-300:]}"
    result = process.values(done.stderr)
    return wrong_opus(row, result, channels) if channels else wrong_aac(row, result, args.backend)


def check(args, rows):
    # An AAC decoder has no choice of channels.
    jobs = [(row, channels) for row in rows.values() for channels in ((1, 2) if args.format == "opus" else (0,))]
    with ThreadPoolExecutor(max(1, process.available_cpus() // 2)) as pool:
        found = list(pool.map(lambda job: problem(args, *job), jobs))
    for (row, channels), text in zip(jobs, found, strict=True):
        if text:
            print(row["stream_id"], *([f"with {channels} channels"] if channels else []), text)
    bad, refused = sum(map(bool, found)), found.count(None)
    print(f"{len(rows)} streams, {f'{refused} refused by Windows, ' if args.backend == 'mf' else ''}"
          f"{bad} of {len(jobs)} runs failed", flush=True)
    args.refused = [row["stream_id"] for (row, _), text in zip(jobs, found, strict=True) if text is None]
    return not bad


def container(form, data, count, path, channels=2):
    """Write a file that FFmpeg reads, with the stream so many times."""
    if form == "opus":
        path.write_bytes(ogg.write(ogg.read_vector(data) * count, channels))
    else:
        path.write_bytes(aac.matroska(aac.unpack(data), count))


def trial(args, stream, count):
    channels = ["--channels", args.channels] if args.format == "opus" else []
    return wmedia(args, "run", stream, "--times", count, *channels)


def sound(args, row):
    """Samples per channel, sample rate and channels. The stream does not tell before all of it is decoded."""
    done = subprocess.run(trial(args, streams.stream_path(row, args.root), 1), check=True, capture_output=True,
                          text=True)
    result = process.values(done.stderr)
    return tuple(int(result[key]) for key in ("samples", "sample_rate", "channels"))


def run_wmedia(args, stream, count, seconds):
    with tempfile.TemporaryFile("w+", encoding="utf-8") as log:
        _, cpu, memory = process.timed(trial(args, stream, count), log)
        log.seek(0)
        result = process.values(log.read())
    if int(result["samples"]) != round(seconds * int(result["sample_rate"])):
        raise ValueError(f"wmedia returned {result['samples']} samples")
    return {"realtime": seconds / float(result["codec_seconds"]), "cpu": cpu * 1000 / seconds, "memory": memory}


def run_ffmpeg(args, stream, _, seconds):
    codec = REFERENCE[args.format]
    cmd = ["ffmpeg", "-hide_banner", "-nostdin", "-stats", "-xerror", "-threads", 1, "-c:a", codec, "-i", stream,
           "-c:a", "pcm_f32le", "-f", "null", "-"]
    with tempfile.TemporaryFile("w+", encoding="utf-8", errors="replace") as log:
        spent, cpu, memory = threads.timed(cmd, log, f"dec0:0:{codec}")
        log.seek(0)
        text = log.read()
        times = re.findall(r"\btime=(\d+):(\d+):([0-9.]+)", text)
    if args.reference == "both":
        layout = "mono" if args.channels == 1 else "stereo"
        if not re.search(rf"Audio: pcm_f32le, 48000 Hz, {layout}\b", text):
            raise ValueError(f"FFmpeg did not return {layout} samples")
    hours, minutes, rest = map(float, times[-1]) if times else (0, 0, 0)
    if abs(hours * 3600 + minutes * 60 + rest - seconds) > 0.1:
        raise ValueError(f"FFmpeg did not decode {seconds:.1f} seconds")
    return {"realtime": seconds / spent, "cpu": cpu * 1000 / seconds, "memory": memory}


SIDES = {records.OURS: run_wmedia, "ffmpeg": run_ffmpeg, "libopus": opus_reference.decode}


def speed(args, rows):
    version = opus_reference.prepare(args)
    if args.reference != "libopus":
        threads.clock()  # Fails early where a thread cannot be timed.
    if not check(args, rows):
        raise ValueError("a wrong decoder has no speed")
    if args.refused:
        raise ValueError(f"cannot time streams that Windows refuses: {', '.join(args.refused)}")
    cpu = cpu_load.host()
    measured = []
    for name, row in rows.items():
        samples, rate, channels = sound(args, row)
        if args.format == "opus" and (samples, rate, channels) != (int(row["frames"]), 48_000, args.channels):
            raise ValueError(f"{name}: unexpected Opus sample count, rate or channels")
        count = math.ceil(LONG * rate / samples)
        seconds = samples * count / rate
        with tempfile.TemporaryDirectory() as folder:
            ours = streams.stream_path(row, args.root)
            paths = {records.OURS: ours}
            if args.reference != "ffmpeg":
                paths["libopus"] = ours
            if args.reference != "libopus":
                other = Path(folder) / "stream"
                container(args.format, ours.read_bytes(), count, other, args.channels)
                paths["ffmpeg"] = other
            sides = {side: lambda run=SIDES[side], stream=stream, count=count, seconds=seconds:
                     cpu_load.alone(cpu, lambda: run(args, stream, count, seconds))
                     for side, stream in paths.items()}
            measured_sides = dual.trials(sides, args.rounds)
        point = []
        layout = {1: "mono", 2: "stereo"}.get(channels, f"{channels}ch")
        for side, runs in measured_sides.items():
            point += RECORDS.rows(args, version, records.middle(runs), decoder=side, stream_id=name,
                                  stream_sha256=row["stream_sha256"],
                                  protocol=opus_reference.protocol(args, REFERENCE[args.format], layout, rate, count)
                                  + BACKENDS[args.backend])
        # What is done stays if another program disturbs the rest.
        if args.save and args.reference != "both":
            RECORDS.append(args.results, point)
        measured += point
        print(f"{name} ({layout}) complete", flush=True)
    if args.reference == "both":
        return dual.finish(args, RECORDS, measured, "libopus")
    print(table(measured))
    return True


def table(rows):
    """Markdown with both speeds and their ratio."""
    reference = opus_reference.label(rows)
    lines = [f"| Stream | Times real time, wmedia / {reference} | Ratio | CPU ms per second of sound | Memory MiB |",
             "|---|---:|---:|---:|---:|"]
    ratios = []
    for key, (own, other) in RECORDS.points(rows).items():
        ratios.append(own["realtime"] / other["realtime"])
        point = RECORDS.names(key)
        layout = f" ({point['protocol'].split('/')[2]})" if opus_reference.direct(rows) else ""
        lines.append(f"| {point['stream_id']}{layout} | {own['realtime']:.0f} / {other['realtime']:.0f} "
                     f"| {ratios[-1]:.1%} | {own['cpu']:.1f} / {other['cpu']:.1f} "
                     f"| {own['memory']:.0f} / {other['memory']:.0f} |")
    return ("\n".join(lines) + f"\n\nGeometric mean relative to {reference}: {geometric_mean(ratios):.1%}. "
            f"{sum(r >= 0.9 for r in ratios)} of {len(ratios)} reached 90%.")


def report(args, rows):
    def wanted(row):
        return (row["protocol"].split("/")[0] == args.format
                and row["protocol"].endswith("/mf") == (args.backend == "mf") and opus_reference.matches(args, row)
                and (rows is None or row["stream_id"] in rows))
    if args.reference == "both":
        return dual.report(args, RECORDS, "libopus", wanted, rows)
    return RECORDS.report(args.results, args.machine, wanted, table, "{stream_id}".format_map,
                          limit=opus_reference.limit(args))


def perform(args):
    opus_reference.validate(args)
    if args.action == "report":
        return report(args, selection.stream_filter(args, codec=args.format))
    return {"check": check, "speed": speed}[args.action](args, selection.checked_streams(args, codec=args.format))


def main(argv, prog, form):
    parser = argparse.ArgumentParser(prog=prog, description=__doc__)
    driver.options(parser, encoded=True)
    opus_reference.options(parser, form, decode=True)
    parser.set_defaults(format=form, backend="software", refused=())
    if form == "aac":
        parser.add_argument("--backend", choices=BACKENDS, help="our decoder by default, or that of Windows")
    driver.run(parser, RESULTS, perform, argv)
