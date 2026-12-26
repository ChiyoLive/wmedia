"""Opus packets in the files of the test vectors and in Ogg, which FFmpeg reads. See RFC 3533 and RFC 7845."""
import struct
import zlib

# The checksum of Ogg takes the bits of each byte in the other order than zlib.
REVERSED = bytes(int(f"{i:08b}"[::-1], 2) for i in range(256))
# Samples of a frame at 48 kHz by the first five bits of a packet.
SAMPLES = [480, 960, 1920, 2880] * 3 + [480, 960] * 2 + [120, 240, 480, 960] * 4
SERIAL = 1


def checksum(data):
    value = zlib.crc32(data.translate(REVERSED), 0xFFFFFFFF) ^ 0xFFFFFFFF
    return int(f"{value:032b}"[::-1], 2)


def samples(packet):
    """Samples per channel of an Opus packet."""
    frames = (1, 2, 2, packet[1] & 63 if len(packet) > 1 else 0)[packet[0] & 3]
    return frames * SAMPLES[packet[0] >> 3]


def read_vector(data):
    """The packets of a file with the length and the range coder state before each."""
    found, at = [], 0
    while at < len(data):
        length, _ = struct.unpack_from(">II", data, at)
        packet = data[at + 8:at + 8 + length]
        if not length or len(packet) != length:
            raise ValueError("empty or incomplete packet")
        found.append(packet)
        at += 8 + length
    return found


def read(data):
    """The packets of one Ogg stream, without the two headers."""
    found, at, open_packet = [], 0, b""
    while at < len(data):
        if data[at:at + 4] != b"OggS":
            raise ValueError("not an Ogg page")
        lacing = data[at + 27:at + 27 + data[at + 26]]
        at += 27 + len(lacing)
        for size in lacing:
            open_packet += data[at:at + size]
            at += size
            if size < 255:
                found.append(open_packet)
                open_packet = b""
    if len(found) < 2 or not found[0].startswith(b"OpusHead"):
        raise ValueError("not an Ogg Opus file")
    return found[2:]


def write(packets, channels=2):
    """An Ogg Opus file that keeps all samples, because it names no pre-skip."""
    out = []

    def page(flags, position, group):
        lacing = b"".join(b"\xff" * (len(p) // 255) + bytes([len(p) % 255]) for p in group)
        head = struct.pack("<4sBBqIII", b"OggS", 0, flags, position, SERIAL, len(out), 0) + bytes([len(lacing)]) + lacing
        data = head + b"".join(group)
        out.append(data[:22] + struct.pack("<I", checksum(data)) + data[26:])

    page(2, 0, [struct.pack("<8sBBHIhB", b"OpusHead", 1, channels, 0, 48_000, 0, 0)])
    page(0, 0, [b"OpusTags" + bytes(8)])
    position, group, used = 0, [], 0
    for packet in packets:
        # A page has at most 255 segments. Keep packets whole.
        if used + len(packet) // 255 + 1 > 255:
            page(0, position, group)
            group, used = [], 0
        group.append(packet)
        used += len(packet) // 255 + 1
        position += samples(packet)
    page(4, position, group)
    return b"".join(out)
