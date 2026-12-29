#!/usr/bin/python3 -I
"""A synthetic camera with a microphone, with the protocol of FreeMix's macOS camera helper: a grey picture and
250 Hz at 0.25 on both sides. For node_return.sh.

The file `talker.mic` beside it, if there is one, says what the list of microphones is like: `late 4` makes the first
answer to each node 4 s late, `gone` leaves the microphone out."""
import math, os, struct, sys, time
out = sys.stdout.buffer
W, H, RATE, HZ = 320, 180, 48000, 250


def text(b):
    return struct.pack("<I", len(b)) + b


def every(seconds):
    """Counts periods of the monotonic clock. A late one is not made up for by a burst."""
    n = int(time.monotonic() / seconds) + 1
    while True:
        time.sleep(max(0, n * seconds - time.monotonic()))
        yield n
        n += 1


if sys.argv[1:] == ["discover"]:
    out.write(b"FMCAMD2\0" + bytes([0]) + struct.pack("<I", 1) + text(b"Talker-1") + text(b"Talker") + struct.pack("<5I", 1, W, H, 30, 1))
elif sys.argv[1:] == ["discover-audio"]:
    beside = os.path.realpath(__file__) + ".mic"
    word, *more = (open(beside).read().split() if os.path.exists(beside) else []) or [""]
    asked = "%s.%d" % (beside, os.getppid())
    if word == "late" and not os.path.exists(asked):
        open(asked, "w").close()
        time.sleep(float(more[0]))
    if word == "gone":
        out.write(b"FMAUDD1\0" + bytes([0]) + struct.pack("<I", 0))
        sys.exit(0)
    out.write(b"FMAUDD1\0" + bytes([0]) + struct.pack("<I", 1) + text(b"Mic-1") + text(b"Talker's microphone") + struct.pack("<IIB", 1, RATE, 2))
elif sys.argv[1] == "capture" and sys.argv[2] == "Talker-1":
    out.write(b"FMCAMF3\0")
    body = bytes((128, 128, 128, 255)) * (W * H)
    for n in every(1 / 30):
        head = struct.pack("<QQqiqiIIIIBB", n, 0, n, 30, 1, 30, W, H, W * 4, len(body), 1, 2)
        out.write(struct.pack("<I", len(head) + len(body)) + head + body)
        out.flush()
elif sys.argv[1:3] == ["capture-audio", "Mic-1"]:
    out.write(b"FMAUDF1\0")
    size = RATE // 100
    for n in every(0.01):
        body = b"".join(struct.pack("<ff", v, v) for v in (0.25 * math.sin(2 * math.pi * HZ * (n * size + i) / RATE) for i in range(size)))
        head = struct.pack("<QQqiIBII", n, 0, n * size, RATE, RATE, 2, size, len(body))
        out.write(struct.pack("<I", len(head) + len(body)) + head + body)
        out.flush()
else:
    sys.exit(2)
