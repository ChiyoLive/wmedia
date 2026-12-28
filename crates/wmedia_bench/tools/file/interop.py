"""Run the generated file-import examples against a pair of release builds."""
import argparse
from array import array
import hashlib
import json
import math
from pathlib import Path
import random
import struct
import subprocess
import sys
import tempfile

import _common  # noqa: F401
import corpus
import files
import playback as bench
import process

RATE = 48000
LONG = 3 * RATE + 13
# 125 full Layer III frames and a partial frame. Leave enough room for
# a 1,105-sample start edit without needing a second end trim packet.
MP3_FRAMES = 3 * RATE + 113
SHORT = RATE + 13
BURST = 512


def require(ok, message):
    if not ok:
        raise ValueError(message)


def ffmpeg(*args):
    return subprocess.run(["ffmpeg", "-nostdin", "-loglevel", "error", "-xerror", *map(str, args)],
                          check=True, stdout=subprocess.PIPE, timeout=120).stdout


def floats(data):
    samples = array("f", data)
    if sys.byteorder != "little":
        samples.byteswap()
    return samples


def relative(actual, expected):
    require(len(actual) == len(expected) > 0, "sample counts differ")
    power = sum(x * x for x in expected)
    require(power > 0.0, "empty reference signal")
    return math.sqrt(sum((x - y) ** 2 for x, y in zip(actual, expected, strict=True)) / power)


def ranges(n):
    for c in range(2):
        for at in (73, n // 2 - 95, n - 1789):
            yield c, at + c * 721


def markers(n):
    """Independent, aperiodic noise bursts. Keep a quiet background between bursts."""
    rng = random.Random(20261227)
    data = array("f", (rng.uniform(-0.02, 0.02) for _ in range(n * 2)))
    for c, start in ranges(n):
        noise = [rng.uniform(-1, 1) for _ in range(BURST + 4)]
        for i in range(BURST):
            data[2 * (start + i) + c] = sum(noise[i:i + 5]) * 0.18
    return data


def alignment(samples, source):
    """Peak normalized correlation per marker, measured independently on L and R."""
    result = []
    for c, start in ranges(len(source) // 2):
        pos = 2 * start + c
        expected = source[pos:pos + 2 * BURST:2]
        power = sum(v * v for v in expected)

        def score(lag):
            i = pos + 2 * lag
            actual = samples[i:i + 2 * BURST:2]
            scale = math.sqrt(power * sum(v * v for v in actual))
            return sum(x * y for x, y in zip(expected, actual, strict=True)) / max(scale, 1e-30)

        best, lag = max((score(i), i) for i in range(-64, 65))
        require(best >= 0.80 and lag == 0, f"channel {c}, marker {start}, lag {lag}, correlation {best:.5f}")
        result.append(dict(channel=c, position=start, lag=lag, correlation=best))
    return result


def wave(rate, channels, bits, floating, pcm):
    """Include non-audio chunks, odd-byte padding, and a noncanonical header."""
    size = channels * (bits // 8)
    fmt = struct.pack("<HHIIHH", 3 if floating else 1, channels, rate, rate * size, size, bits)

    def chunk(tag, payload):
        return tag + struct.pack("<I", len(payload)) + payload + b"\0" * (len(payload) % 2)

    body = b"WAVE" + chunk(b"JUNK", b"odd") + chunk(b"fmt ", fmt) + chunk(b"data", pcm)
    return b"RIFF" + struct.pack("<I", len(body)) + body


def exact_wave(bits, floating, channels, frames):
    """Convert integer extrema and non-symmetric samples independently of the muxer."""
    scale = 1 << (bits - 1)
    peaks = [0, scale - 1, -scale, -1, scale // 2, 1]
    source = bytearray()
    expected = bytearray()
    for i in range(frames * channels):
        n = peaks[i] if i < len(peaks) else (i * 906671 + i * i) % (2 * scale) - scale
        value = struct.pack("<f", n / scale)
        expected.extend(value)
        if floating:
            source.extend(value)
        elif bits == 8:
            source.append(n + 128)
        else:
            source.extend(n.to_bytes(bits // 8, "little", signed=True))
    return wave(44100, channels, bits, floating, source), bytes(expected)


def gained_opus(data):
    """Set the input hint to 44.1 kHz and output gain to −6 dB with a valid Ogg CRC."""
    b = bytearray(data)
    require(b[26:28] == b"\x01\x13" and b[28:36] == b"OpusHead", "unexpected OpusHead")
    require(int.from_bytes(b[38:40], "little") == 312, "example requires 312 samples of pre-skip")
    struct.pack_into("<Ih", b, 40, 44100, -6 * 256)
    b[22:26] = bytes(4)
    crc = 0
    for v in b[:47]:
        crc ^= v << 24
        for _ in range(8):
            crc = ((crc << 1) ^ (0x04C11DB7 if crc >> 31 else 0)) & 0xFFFFFFFF
    struct.pack_into("<I", b, 22, crc)
    return b


def hashes(path):
    cmd = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "packet=data_hash",
           "-show_data_hash", "sha256", "-of", "json", path]
    data = json.loads(subprocess.check_output(cmd, timeout=60))
    values = [packet["data_hash"] for packet in data["packets"]]
    require(values, "no audio packets")
    return values


def late_movie(data):
    """Prepend a one-quarter-second empty edit without moving any media data."""
    raw = bytearray(data)
    tags = [raw.index(t) for t in (b"moov", b"trak", b"edts", b"elst")]
    p = tags[-1]
    require(raw.index(b"mdat") < tags[0] and tags == sorted(tags)
            and raw[p + 4:p + 12] == struct.pack(">II", 0, 1), "expected a trailing movie and one v0 edit")
    for pos in tags:
        size = struct.unpack_from(">I", raw, pos - 4)[0]
        struct.pack_into(">I", raw, pos - 4, size + 12)
    for tag, offset in ((b"mvhd", 20), (b"tkhd", 24)):
        pos = raw.index(tag) + offset
        duration = struct.unpack_from(">I", raw, pos)[0]
        struct.pack_into(">I", raw, pos, duration + RATE // 4)
    struct.pack_into(">I", raw, p + 8, 2)
    raw[p + 12:p + 12] = struct.pack(">IiI", RATE // 4, -1, 65536)
    return raw


class Suite:
    def __init__(self, args, tmp):
        self.args = args
        self.tmp = tmp
        self.evidence = args.evidence
        self.binary = args.bin

    def save(self, name, values):
        if self.evidence:
            (self.evidence / f"{name}.json").write_text(files.compact(values) + "\n", encoding="utf-8")

    def play(self, name, path, *, binary=None, track=1, expected=None, channels=2, extra=()):
        print(name, end=" ", flush=True)
        work = self.tmp / name
        work.mkdir()
        ref = None
        if expected:
            ref = files.reference(dict(sample_rate=44100, channels=channels), len(expected) // (4 * channels),
                                  hashlib.sha256(expected).hexdigest())
        binary = binary or self.binary
        result = bench.check_track(binary, path, track, ref, work, evidence=self.evidence,
                                   label=name, keep=True, positions=extra)
        seq = result["sequence"]
        print(seq["frames"], bench.formats(seq), seq["seek_state"], "max seek RMS",
              max(v["rms"] for v in result["seeks"]), flush=True)
        self.save(name, result)
        require(all(s["rms"] < 1e-5 for s in result["seeks"]), f"{name}: seek differs from sequential PCM")
        return result, (work / "full.pcm").read_bytes()

    def lossless(self):
        for n, floating, channels in ((8, False, 2), (16, False, 2), (24, False, 2), (32, False, 2),
                                      (32, True, 2), (16, False, 1)):
            name = f"wav-{n}-{'float' if floating else 'int'}-{channels}"
            data, expected = exact_wave(n, floating, channels, 1003 if channels == 1 else 9893)
            path = self.tmp / f"{name}.mp3"
            path.write_bytes(data)
            self.play(name, path, expected=expected, channels=channels)
            if channels == 1:
                row = bench.run(self.binary, path, passes=40)
                require(int(row["frames"]) == 40120 and all(row[f"pass_{i}"] == "1003" for i in range(40)),
                        "short WAVE loop drifted")
                self.save("wav-40", row)
            elif not floating and n in (16, 24):
                flac = self.tmp / f"{name}.flac"
                ffmpeg("-i", path, "-c:a", "flac", flac)
                self.play(f"flac-{n}", flac, expected=expected)

    def mp3_boundary(self, name, options, source):
        """A 13-sample tail can need padding across two compressed packets."""
        raw = self.tmp / f"{name}.f32"
        raw.write_bytes(source.tobytes())
        path = self.tmp / f"{name}.mp3"
        ffmpeg("-f", "f32le", "-ar", RATE, "-ac", 2, "-i", raw, *options.split(), path)
        probe = subprocess.check_output(["ffprobe", "-v", "error", "-select_streams", "a:0",
                                         "-show_packets", "-of", "json", path], timeout=20)
        packets = json.loads(probe)["packets"]
        skips = [s for packet in packets for s in packet.get("side_data_list", [])
                 if s["side_data_type"] == "Skip Samples"]
        start = sum(int(s["skip_samples"]) for s in skips)
        end = sum(int(s["discard_padding"]) for s in skips)
        # FFmpeg 7.1 can restrict the end edit to the last packet. Honor the
        # actual range in this file, even when it differs from the input.
        frames = len(packets) * 1152 - start - end
        require(start == 1105 and frames in (LONG, 3 * RATE + 1152 - start),
                f"unexpected {name} edits ({start}, {end})")
        _, pcm = self.play(name, path)
        other = ffmpeg("-i", path, "-map", "0:a:0", "-f", "f32le", "-")
        require(len(pcm) == len(other) == frames * 8 and relative(floats(pcm), floats(other)) < 0.001,
                f"{name} disagrees with the file edits")
        self.save(name + "-edits", dict(input_frames=len(source) // 2, valid_frames=frames,
                                         packets=len(packets), start=start, end=end))

    def lossy(self):
        require(sys.byteorder == "little", "generated f32 input requires a little-endian host")
        self.cover = self.tmp / "cover.png"
        ffmpeg("-f", "lavfi", "-i", "color=c=yellow:s=16x16", "-frames:v", 1, "-threads", 1, self.cover)
        full, short = markers(LONG), markers(SHORT)
        for name, fmt, options in (
            ("cbr", "mp3", "-c:a libmp3lame -b:a 128k"),
            ("vbr", "mp3", "-c:a libmp3lame -q:a 2"),
            ("vorbis", "ogg", "-c:a libvorbis -q:a 6"),
            ("opus", "ogg", "-c:a libopus -b:a 128k -frame_duration 20"),
            ("opus-short", "opus", "-c:a libopus -b:a 128k -frame_duration 20"),
            ("lc", "m4a", "-c:a aac -b:a 192k -aac_pns 0 -movie_timescale 48000"),
            ("pns", "m4a", "-c:a aac -b:a 192k -aac_coder twoloop -aac_pns 1 -movie_timescale 48000"),
        ):
            source = short if name == "opus-short" else full
            if fmt == "mp3":
                self.mp3_boundary(name + "-boundary", options, full)
                source = markers(MP3_FRAMES)
            raw = self.tmp / f"{name}.f32"
            raw.write_bytes(source.tobytes())  # All three native validation targets are little endian.
            path = self.tmp / f"{name}.{fmt}"
            ffmpeg("-f", "f32le", "-ar", RATE, "-ac", 2, "-i", raw, *options.split(), path)
            result, data = self.play(name, path)
            seq = result["sequence"]
            require(int(seq["frames"]) == len(source) // 2
                    and bench.formats(seq)[0][2:] == (RATE, 2), "unexpected presentation length or format")
            samples = floats(data)
            scores = alignment(samples, source)
            other = floats(ffmpeg("-i", path, "-map", "0:a:0", "-f", "f32le", "-"))
            n = min(len(samples), len(other))
            error = relative(samples[:n], other[:n])
            print("minimum correlation", round(min(s["correlation"] for s in scores), 4),
                  "external relative RMS", error, "external frames", len(other) // 2, flush=True)
            metrics = dict(markers=scores, reference_frames=len(other) // 2, compared=n // 2, relative_rms=error)
            require(abs(len(other) - len(samples)) <= 2 * 1024, f"{name}: external length")
            if name == "pns":
                # Generated noise has a specified energy, but its samples
                # depend on the decoder. Still require exact marker timing
                # and the same strict seek error as for every other input.
                def power(pcm, c):
                    return sum(v * v for v in pcm[c:n:2])

                db = [10 * math.log10(power(samples, c) / power(other, c)) for c in (0, 1)]
                require(all(abs(v) < 0.5 for v in db), f"PNS channel energy difference {db} dB")
                self.save(name + "-markers", dict(**metrics, channel_db=db))
                shifted = self.tmp / "pns-edit.m4a"
                shifted.write_bytes(late_movie(path.read_bytes()))
                edit, edited_pcm = self.play("pns-edit", shifted, binary=self.args.lc_bin)
                require(edited_pcm == data and bench.formats(edit["sequence"]) == [(0, RATE // 4, RATE, 2)],
                        "empty edit changed synthesized noise")
                continue
            self.save(name + "-markers", metrics)
            limit = 0.02 if name.startswith("opus") else 0.001
            require(error < limit, f"{name}: external relative RMS {error}")
            if name == "opus-short":
                gain = self.tmp / "gain"
                gain.write_bytes(gained_opus(path.read_bytes()))
                check, pcm = self.play("opus-gain", gain)
                require(bench.formats(check["sequence"]) == [(0, 312, RATE, 2)], "Opus clock changed")
                require(int(check["replay"]["frames"]) == 96026 and
                        any(s["target"] == 24007 and s["frames"] == 24006 for s in check["seeks"]),
                        "Opus pre-skip, seek or end")
                require(relative(floats(pcm), [v * 10 ** (-6 / 20) for v in samples]) < 1e-5,
                        "output gain was not applied exactly once")
            if name == "lc":
                self.movies(path, data)
            if name == "vbr":
                cover = self.tmp / "cover.mp3"
                ffmpeg("-i", path, "-i", self.cover, "-map", "0:a", "-map", "1:v",
                       "-c", "copy", "-id3v2_version", 3, "-disposition:v", "attached_pic", cover)
                require(self.play("mp3-cover", cover)[1] == data, "cover changed MP3 PCM")

    def movies(self, file, expected):
        for name in ("movie", "art", "empty-edit"):
            path = self.tmp / f"{name}.mp4"
            if name == "empty-edit":
                path.write_bytes(late_movie(file.read_bytes()))
            else:
                video = (["-f", "lavfi", "-i", "color=blue:s=64x48:d=3:r=24"] if name == "movie"
                         else ["-i", self.cover])
                flags = (["-c:v", "mpeg4"] if name == "movie" else
                         ["-c:v", "copy", "-disposition:v", "attached_pic"])
                ffmpeg("-i", file, *video, "-map", "0:a", "-map", "1:v", "-c:a", "copy", *flags,
                       "-movie_timescale", RATE, path)
            require(hashes(file) == hashes(path), f"{name} changed AAC access units")
            if name == "movie":
                probe = bench.run(self.binary, path, phase="probe")
                require(probe["track_2"].startswith("Video,unsupported,"), "expected unsupported MP4 video")
            check, pcm = self.play(name, path, binary=self.args.lc_bin)
            require(pcm == expected, f"{name} changed AAC presentation")
            start = RATE // 4 if name == "empty-edit" else 0
            require(bench.formats(check["sequence"]) == [(0, start, RATE, 2)], "wrong AAC start")

    def fails(self, name, file, expected, *, binary=None, track=1, after=False):
        """Require a controlled error with an explicit classification, never a panic."""
        cmd = [binary or self.binary, file, "--track", str(track)]
        r = subprocess.run(cmd, text=True, capture_output=True, timeout=20)
        prefix = int(process.values(r.stdout).get("prefix_frames", 0))
        require(r.returncode == 1 and r.stderr.startswith("file error: ") and expected in r.stderr
                and (prefix > 0) == after, f"{name}: {r.returncode} {r.stdout} {r.stderr}")
        print(name, r.stderr.strip(), "prefix", prefix, flush=True)
        self.save(name, dict(error=r.stderr.strip(), prefix_frames=prefix))

    def extensions(self):
        # These are ISO development vectors, not a new source for the file lock.
        rows = files.pinned()
        for name, config, layout, count, core in (
            ("iso-sbr", "131056e598", [(0, 0, 48000, 2)], 1544192, (24000, 2)),
            ("iso-ps", "140006040000000056e5a8", [(0, 0, 32000, 1), (216126, 216126, 32000, 2)],
             434176, (16000, 1)),
        ):
            row = rows[name]
            require(row["split"] == "dev", "expected a development source")
            file = files.checked(row, files.file_path(row, self.args.root))
            original = file.read_bytes()
            asc = bytes.fromhex(config)
            require(original.count(asc) == 1 and original.index(asc) - original.index(b"esds") in range(4, 64),
                    "unexpected AudioSpecificConfig")
            implicit = self.tmp / f"{name}.m4a"
            implicit.write_bytes(original.replace(asc, asc[:-3] + bytes(3)))
            require(hashes(implicit) == hashes(file), "implicit variant changed AAC packets")
            self.fails(name + "-off", file, "enable the he_aac_dec feature", binary=self.args.lc_bin)
            extra = (216125, 216126, 227095) if name == "iso-ps" else ()
            result, data = self.play(name, file, extra=extra)
            require(int(result["sequence"]["frames"]) == count and bench.formats(result["sequence"]) == layout,
                    "declared HE-AAC format or length")
            enabled, raw = self.play(name + "-implicit", implicit, extra=extra)
            require(data == raw and bench.formats(enabled["sequence"]) == layout, "implicit HE-AAC differed")
            off = self.play(name + "-core", implicit, binary=self.args.lc_bin)[0]["sequence"]
            require(bench.formats(off) == [(0, 0, *core)] and int(off["frames"]) == count // 2, "LC core")
            # Use decoded channel positions on the shared span. FFmpeg produces
            # stereo even before the PS extension and retains the filter delay.
            samples = floats(data)
            other = floats(ffmpeg("-i", file, "-map", "0:a:0", "-f", "f32le", "-"))
            require(len(other) == 2 * count, "unexpected reference layout")
            comparison = []
            for (a, _, _, channels), (b, *_) in zip(layout, layout[1:] + [(count - 963,)], strict=True):
                first = bench.offset(layout, a) // 4
                idx = range(a, b, max(1, (b - a) // 32000))
                actual = [samples[first + (p - a) * channels + c % channels] for p in idx for c in (0, 1)]
                error = {shift: relative(actual, [other[(p + shift) * 2 + c] for p in idx for c in (0, 1)])
                         for shift in (961, 962, 963)}
                print(name, "from", a, "relative RMS", error, flush=True)
                require(min(error, key=error.get) == 962 and error[962] < (0.1 if a else 0.001),
                        "HE-AAC timing or channel difference")
                comparison.append(dict(start=a, end=b, stride=idx.step, error=error))
            self.save(name + "-external", comparison)
            self.late_sbr(name, implicit, count, core)

    def late_sbr(self, name, file, count, core):
        """A silent LC access unit instead of the first SBR header delays detection."""
        rate, channels = core
        middle = count // 4  # Each of these two vectors next signals SBR halfway through.
        cmd = ["ffprobe", "-v", "error", "-select_streams", "a:0", "-read_intervals", "%+#1",
               "-show_entries", "packet=pos,size", "-of", "json", file]
        packet = json.loads(subprocess.check_output(cmd, timeout=20))["packets"][0]
        pos, size = int(packet["pos"]), int(packet["size"])
        # SCE or CPE, tag 0, zero gain, long windows without bands or tools, ID_END.
        silent = bytes.fromhex("00000007" if channels == 1 else "2000000000000e")
        require(len(silent) <= size, "unexpected first packet")
        edited = bytearray(file.read_bytes())
        edited[pos:pos + size] = silent.ljust(size, b"\0")
        path = self.tmp / f"late-{name}.m4a"
        path.write_bytes(edited)
        row = self.play(f"late-{name}", path, extra=(middle - 1, middle, middle + 1))[0]["sequence"]
        expected = [(0, 0, rate, channels), (middle, middle * 2, rate * 2, 2)]
        require(bench.formats(row) == expected and int(row["frames"]) == middle * 3
                and abs(float(row["seconds"]) - count / (2 * rate)) < 1e-8,
                "duplicated audio on late SBR start")

    def long_files(self):
        for name in ("indexed", "unindexed"):
            path = self.tmp / f"{name}.mp3"
            ffmpeg("-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo", "-t", 180, "-c:a", "libmp3lame",
                   "-b:a", "128k", "-write_xing", int(name == "indexed"), "-id3v2_version", 0, path)
            if name == "unindexed":
                require(path.read_bytes()[0] == 0xFF, "expected a tagless MP3")
            target = 150 * RATE + 37
            values = {}
            for phase in ("probe", "first", "scan", "seek-first"):
                trace = self.evidence / f"{name}-{phase}.csv" if self.evidence else None
                row = bench.run(self.binary, path, phase=phase, trace=trace,
                                seek=(target, RATE) if phase == "seek-first" else None)
                values[phase] = row
            want = "Ready" if name == "indexed" else "NeedsScan"
            size = path.stat().st_size
            start = 1105 if name == "indexed" else 0
            require(values["probe"]["seek_state"] == want and int(values["first"]["first_pts"]) == start
                    and int(values["seek-first"]["first_pts"]) == target, f"{name} seek or start")
            reads = [int(values[k][field + "_bytes"]) for k, field in
                     zip(values, ("probe", "first", "scan", "seek"), strict=True)]
            require(reads[0] + reads[1] < size // 4 and reads[3] < size // 4, "excessive read-ahead")
            require(reads[2] == 0 if name == "indexed" else reads[2] > size // 2, "missing or implicit scan")
            heap = [int(row["heap_peak"]) for row in values.values()]
            require(max(heap) < size, "unexpected full-file allocation")
            print(name, size, "bytes, traffic", reads, "heap", heap, flush=True)
            self.save(name, dict(size=size, **values))

    def damage(self):
        wave = (self.tmp / "wav-16-int-2.mp3").read_bytes()
        flac = (self.tmp / "wav-24-int-2.flac").read_bytes()
        ogg = (self.tmp / "opus.ogg").read_bytes()
        unindexed = (self.tmp / "unindexed.mp3").read_bytes()
        for name, data, error, prefix in (
                ("wave-signature", wave[:3], "Truncated", False),
                ("wave-short", wave[:11], "Truncated", False),
                ("wave-end", wave[:-1], "Truncated", False),
                ("wave-forged", wave[:16] + b"\xff" * 4 + wave[20:], "Invalid", False),
                ("wave-codec", wave[:32] + b"\x07\x00" + wave[34:], "mu-law", False),
                ("mp3-tag", b"ID3\x04\x00\x00" + b"\x7f" * 4 + unindexed[:8192], "Truncated", False),
                ("mp3-many", (b"ID3\x04" + bytes(6)) * 65 + unindexed[:8192], "Limit", False),
                ("mp3-tail", unindexed[:8192], "Truncated", True),
                ("flac-crc", flac[:-1] + bytes([flac[-1] ^ 1]), "CRC", True),
                ("ogg-crc", ogg[:-1] + bytes([ogg[-1] ^ 1]), "CRC", False),
                ("ogg-end", ogg[:-2], "Truncated", False),
        ):
            fresh = self.tmp / name
            fresh.write_bytes(data)
            self.fails("bad-" + name, fresh, error, after=prefix)

        # Select the second sound track in a movie whose first codec is unavailable.
        aac = self.tmp / "lc.m4a"
        movie = self.tmp / "two.m4a"
        ffmpeg("-i", aac, "-map", "0:a", "-map", "0:a", "-c:a:0", "alac", "-c:a:1", "copy",
               "-movie_timescale", RATE, movie)
        probe = bench.run(self.binary, movie, phase="probe")
        require(probe["track_1"] == "Audio,unsupported,alac" and "MP4 audio" in probe["unsupported_1"], "missing ALAC fourcc")
        require(probe["audio_tracks"] == "2" and probe["audio_0"] == "1,unsupported"
                and probe["audio_1"] == "2,aac", f"missing sound track: {probe}")
        self.fails("bad-alac", movie, "MP4 audio sample entry")
        _, second = self.play("second", movie, track=2)
        require(second == (self.tmp / "lc/full.pcm").read_bytes(), "unsupported sibling changed AAC")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--root", type=Path, default=corpus.cache_root())
    parser.add_argument("--bin", type=Path, default=process.binary("examples/file_audio"))
    parser.add_argument("--lc-bin", type=Path, required=True, help="file_audio built without HE-AAC")
    parser.add_argument("--evidence", type=Path, help="empty directory for JSON and range traces")
    args = parser.parse_args()
    if args.evidence:
        args.evidence.mkdir(parents=True, exist_ok=True)
        require(not any(args.evidence.iterdir()), "choose an empty --evidence directory")
    with tempfile.TemporaryDirectory() as tmp:
        suite = Suite(args, Path(tmp))
        suite.lossless()
        suite.lossy()
        suite.long_files()
        suite.damage()
        suite.extensions()
    print("file import checks passed")


if __name__ == "__main__":
    main()
