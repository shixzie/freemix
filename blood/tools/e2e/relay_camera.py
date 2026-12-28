#!/usr/bin/python3 -I
"""Synthetic cameras with the protocol of FreeMix's macOS camera helper.
Synthetic-1 is a hard byte pattern; Scene-1 is a moving picture a codec can
work on, stamped with this machine's monotonic clock (see scene_error in the probe)."""
import struct, sys, time

CAMERAS = [(b"Synthetic-1", b"Synthetic camera"), (b"Scene-1", b"Synthetic scene")]
SIZES = [(640, 360), (1920, 1080)]
out = sys.stdout.buffer

def wave(phase):
    u = phase & 255
    return u * 2 if u < 128 else (255 - u) * 2

def scene(w, h):
    """Every picture is a window on one tall image, a row lower each time."""
    tone = bytes(wave(i) for i in range(256))
    rows = []
    for row in range(256):
        down = row + (row * 13 & 3)
        line = bytearray(b"\xff" * (w * 4))
        for c, (shift, start) in enumerate(((1, 0), (2, 85), (3, 170))):  # B, G, R
            line[c::4] = bytes(tone[((x >> shift) + start + (x * 37 & 7) + down) & 255] for x in range(w))
        rows.append(bytes(line))
    return memoryview(b"".join(rows[i % 256] for i in range(h + 256)))

if sys.argv[1:] == ["discover"]:
    out.write(b"FMCAMD2\0" + bytes([0]) + struct.pack("<I", len(CAMERAS)))
    for texts in CAMERAS:
        for text in texts:
            out.write(struct.pack("<I", len(text)) + text)
        out.write(struct.pack("<I", len(SIZES)))
        for w, h in SIZES:
            out.write(struct.pack("<4I", w, h, 30, 1))
elif len(sys.argv) == 7 and sys.argv[1] == "capture" and sys.argv[2].encode() in (CAMERAS[0][0], CAMERAS[1][0]):
    w, h, num, den = map(int, sys.argv[3:])
    size = w * h * 4
    if sys.argv[2] == "Scene-1":
        pattern, step = scene(w, h), w * 4
    else:
        # A camera picture is opaque: every fourth byte is 255.
        block = bytes(255 if i % 4 == 3 else (i * 7 + (i >> 8) * 13) & 255 for i in range(65536))
        pattern, step = memoryview(block * ((size + 1024) // 65536 + 1)), 4
    out.write(b"FMCAMF3\0")
    n, sent, left_out = int(time.monotonic() * 30) + 1, 0, 0
    while True:
        # A late camera leaves pictures out and counts them, as the real helper does: what it sends is numbered without a hole.
        newest = max(n, int(time.monotonic() * 30))
        left_out += newest - n
        n = newest
        time.sleep(max(0, n / 30 - time.monotonic()))
        head = struct.pack("<QQqiqiIIIIBB", sent, left_out, n, 30, 1, 30, w, h, w * 4, size, 1, 2)
        out.write(struct.pack("<I", len(head) + size) + head)
        at = n % 256 * step
        out.write(pattern[at:at + size])
        out.flush()
        n += 1
        sent += 1
else:
    sys.exit(2)
