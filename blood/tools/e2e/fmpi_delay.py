#!/usr/bin/python3 -I
"""Project-owned cross-language FMPI 1.3 fixture. Stdio only, no SDK linkage."""
from collections import deque
import math
from pathlib import Path
import struct
import sys


MAGIC = b"FMPI\x01"
FRAME = struct.Struct("<5sQI")
PLUGIN = b"test.stereo.delay"
SETTINGS = struct.Struct(f"<IIIIH{len(PLUGIN)}sIcHH4sf")
LATENCY = 37
EDITOR_MARKER = Path(__file__).resolve().with_name("editor-opened")


def configure(body):
    if len(body) != SETTINGS.size:
        return None
    rate, maximum, limit, version, n, name, size, mode, count, length, key, left = SETTINGS.unpack(body)
    if (rate, maximum, version, n, name) != (48000, 4096, 7, len(PLUGIN), PLUGIN):
        return None
    if limit < LATENCY or size != 1 or mode not in (b"N", b"R"):
        return None
    if (count, length, key) != (1, 4, b"left") or not 0 <= left <= 1:
        return None
    return left, -1 if mode == b"R" else 1


def run(reader, writer):
    delay = deque([(0.0, 0.0)] * LATENCY)
    settings = None
    last = 0
    while True:
        header = reader.read(FRAME.size)
        if not header:
            return 0 if last else 2
        if len(header) != FRAME.size:
            return 2
        magic, serial, size = FRAME.unpack(header)
        if magic != MAGIC or serial <= last or not 0 < size <= 96 * 1024:
            return 2
        packet = reader.read(size)
        if len(packet) != size:
            return 2
        tag, body = packet[0], packet[1:]
        if not last:
            if packet != b"\x01\x01\x00\x03\x00":
                return 2
            reply = b"\x10"
        elif tag == 6:
            draft = configure(body)
            if draft is not None:
                settings = draft
            text = b"latency 37" if draft is not None else b"invalid setup"
            reply = struct.pack("<BBBI", 18, 6, draft is not None, len(text)) + text
        elif tag == 8:
            if body:
                return 2
            try:
                EDITOR_MARKER.write_text("opened\n", encoding="utf-8")
            except OSError:
                return 2
            text = b"editor-opened"
            reply = struct.pack("<BBBI", 18, 8, 1, len(text)) + text
        elif tag == 7 and settings and 0 < len(body) <= 4096 * 8 and len(body) % 8 == 0:
            left, right = settings
            out = bytearray(struct.pack("<BI", 19, len(body) // 4))
            for a, b in struct.iter_unpack("<ff", body):
                if not math.isfinite(a) or not math.isfinite(b):
                    return 2
                delay.append((a * left, b * right if b else 0.0))
                out.extend(struct.pack("<ff", *delay.popleft()))
            reply = out
        else:
            return 2
        writer.write(FRAME.pack(MAGIC, serial, len(reply)))
        writer.write(reply)
        writer.flush()
        last = serial


if __name__ == "__main__":
    if sys.argv[1:] != ["--mode", "native"]:
        sys.exit(2)
    sys.exit(run(sys.stdin.buffer, sys.stdout.buffer))
