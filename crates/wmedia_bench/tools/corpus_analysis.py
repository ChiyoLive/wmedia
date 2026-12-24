"""Measurements on the original streams and final packed encoder input."""
from collections import Counter, defaultdict
import json
import math
import subprocess
from fractions import Fraction

from corpus_manifest import ANALYSIS_VERSION


def probe(source):
    fields = "width,height,avg_frame_rate,codec_name,pix_fmt,bit_rate"
    data = subprocess.check_output([
        "ffprobe", "-v", "error", "-protocol_whitelist", "file", "-select_streams", "v:0",
        "-show_entries", "stream=" + fields, "-of", "json", source,
    ])
    streams = json.loads(data)["streams"]
    if not streams:
        raise ValueError(f"{source}: no video stream")
    stream = streams[0]
    return dict(source_width=str(stream["width"]), source_height=str(stream["height"]),
                source_fps=stream["avg_frame_rate"], source_codec=stream["codec_name"],
                source_pixel_format=stream["pix_fmt"], source_bitrate=stream.get("bit_rate", ""))


def probe_audio(source):
    data = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-protocol_whitelist", "file", "-select_streams", "a:0",
        "-show_entries", "stream=codec_name,sample_rate,channels", "-of", "json", source,
    ]))["streams"]
    if not data:
        raise ValueError(f"{source}: no audio stream")
    if data[0]["channels"] > 2:
        raise ValueError(f"{source}: more than two channels")
    return dict(source_audio_codec=data[0]["codec_name"], source_sample_rate=data[0]["sample_rate"],
                source_channels=str(data[0]["channels"]))


def picture_origin(source):
    """Seconds from the start of the file to its first picture."""
    data = json.loads(subprocess.check_output([
        "ffprobe", "-v", "error", "-protocol_whitelist", "file", "-select_streams", "v:0",
        "-show_entries", "stream=start_time:format=start_time", "-of", "json", source,
    ]))
    times = data["streams"][0].get("start_time"), data["format"].get("start_time")
    if None in times:
        raise ValueError(f"{source}: no start time, so the sound cannot be placed")
    return Fraction(times[0]) - Fraction(times[1])


def distribution(values):
    if not values:
        return 0, 0
    return math.fsum(values) / len(values), sorted(values)[math.ceil(.95 * len(values)) - 1]


def analyze(row, path):
    width, height, n = (int(row[k]) for k in ("width", "height", "frame_count"))
    if min(width, height) < 4:
        raise ValueError("Sobel analysis needs at least 4x4 yuv420p")
    # Measure the final Y code values without range expansion. Collect SI/TI
    # and cuts before replacing luma with the binary Sobel edge mask.
    graph = ("setrange=full,siti,scdet=threshold=10,sobel=planes=1,"
             "lut=y='gte(val,64)*255',signalstats,metadata=print:file=-")
    # Some x86 FFmpeg builds count chroma-only changes as cuts when the
    # luma row is narrower than one 32-byte SIMD load.
    cpu_flags = ["-cpuflags", "0"] if width < 32 else []
    log = subprocess.check_output([
        "ffmpeg", *cpu_flags, "-v", "error", "-nostdin", "-xerror", "-f", "rawvideo",
        "-pixel_format", "yuv420p", "-video_size", f"{width}x{height}",
        "-framerate", row["fps"], "-i", path, "-vf", graph, "-f", "null", "-",
    ], text=True)
    metrics = defaultdict(list)
    for line in log.splitlines():
        key, _, value = line.partition("=")
        if key in ("lavfi.siti.si", "lavfi.siti.ti", "lavfi.signalstats.YAVG", "lavfi.scd.time"):
            metrics[key].append(float(value))
    si, ti, edge = (metrics[k] for k in ("lavfi.siti.si", "lavfi.siti.ti", "lavfi.signalstats.YAVG"))
    if (len(si), len(ti), len(edge)) != (n, n, n):
        raise ValueError("incomplete FFmpeg analysis metadata")
    si_mean, si_p95 = distribution(si)
    ti_mean, ti_p95 = distribution(ti[1:])  # no preceding picture for frame zero

    # Use exact integer moments over all luma samples, including between-frame
    # variation. A duplicate requires byte equality of all three planes.
    histogram = Counter()
    previous = None
    duplicates = 0
    area = width * height
    with path.open("rb") as stream:
        for _ in range(n):
            frame = stream.read(area * 3 // 2)
            histogram.update(frame[:area])
            duplicates += frame == previous
            previous = frame
    count = area * n
    total = sum(y * freq for y, freq in histogram.items())
    squares = sum(y * y * freq for y, freq in histogram.items())
    values = dict(si_mean=si_mean, si_p95=si_p95, ti_mean=ti_mean, ti_p95=ti_p95,
                  edge_density=math.fsum(edge) / (255 * n),
                  duplicate_frame_ratio=duplicates / max(1, n - 1), luma_mean=total / count,
                  luma_stddev=math.sqrt(squares * count - total * total) / count)
    return {**{key: f"{value:.6f}" for key, value in values.items()},
            "scene_cut_count": str(len(metrics["lavfi.scd.time"])),
            "analysis_version": ANALYSIS_VERSION}
