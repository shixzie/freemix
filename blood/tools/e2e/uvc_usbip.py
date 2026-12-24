#!/usr/bin/python3 -I
"""A USB camera made of software, for uvc_kernel.sh. It plugs itself into the kernel's virtual USB host controller (vhci_hcd,
the protocol of Documentation/usb/usbip_protocol.rst), so the kernel's own uvcvideo driver finds and drives it like a real one.
Its descriptors follow the USB Video Class 1.1 papers. Pictures: YUYV 320x180 at 15/s and MJPEG 160x120 at 5/s, over a bulk pipe
or, with `iso`, over an isochronous one, as nearly every camera does it: 8000 packets a second of at most 3 KiB, of which each is
delivered once or never.

Usage: uvc_usbip.py DIR [iso]. DIR holds a.yuyv and b.jpg; while DIR/mute exists no picture is sent. SIGTERM pulls the plug.
"""
import os, select, signal, socket, struct, sys, time

DIR = sys.argv[1]
ISO = sys.argv[2:] == ["iso"]
PORT, PAYLOAD = 0, 3072 if ISO else 16384
YUYV, JPEG = open(DIR + "/a.yuyv", "rb").read(), open(DIR + "/b.jpg", "rb").read()
FORMATS = {1: (320, 180, 666666, YUYV), 2: (160, 120, 2000000, JPEG)}


def cs(sub, body): return bytes([len(body) + 3, 0x24, sub]) + body


def frame(sub, w, h, interval, size): return cs(sub, struct.pack("<BBHHIIIIBI", 1, 0, w, h, size * 80, size * 8 * 10000000 // interval, size, interval, 1, interval))


units = cs(2, struct.pack("<BHBBHHHB3s", 1, 0x0201, 0, 0, 0, 0, 0, 3, b"\0\0\0")) + cs(3, struct.pack("<BHBBB", 2, 0x0101, 0, 1, 0))
control = cs(1, struct.pack("<HHIBB", 0x0110, 13 + len(units), 48000000, 1, 1)) + units
color = cs(13, bytes([1, 1, 4]))
kinds = cs(4, struct.pack("<BB16sBBBBBB", 1, 1, b"YUY2\0\0\x10\0\x80\0\0\xaa\0\x38\x9b\x71", 16, 1, 0, 0, 0, 0)) + frame(5, 320, 180, 666666, 115200) + color
kinds += cs(6, bytes([2, 1, 1, 1, 0, 0, 0, 0])) + frame(7, 160, 120, 2000000, 160 * 120 * 2) + color
streaming = cs(1, struct.pack("<BHBBBBBBBBB", 2, 15 + len(kinds), 0x81, 0, 2, 0, 0, 0, 1, 0, 0)) + kinds
body = bytes([8, 11, 0, 2, 14, 3, 0, 0]) + bytes([9, 4, 0, 0, 0, 14, 1, 0, 0]) + control
if ISO:   # nothing to send in the first setting; three packets of 1024 bytes in every microframe in the second
    body += bytes([9, 4, 1, 0, 0, 14, 2, 0, 0]) + streaming + bytes([9, 4, 1, 1, 1, 14, 2, 0, 0]) + struct.pack("<BBBBHB", 7, 5, 0x81, 5, 0x1400, 1)
else: body += bytes([9, 4, 1, 0, 1, 14, 2, 0, 0]) + streaming + struct.pack("<BBBBHB", 7, 5, 0x81, 2, 512, 0)
CONFIG = struct.pack("<BBHBBBBB", 9, 2, 9 + len(body), 2, 1, 0, 0x80, 50) + body
DEVICE = struct.pack("<BBHBBBBHHHBBBB", 18, 1, 0x0200, 0xEF, 2, 1, 64, 0x1D6B, 0x0102, 0x0100, 1, 2, 3, 1)
STRINGS = {0: b"\x09\x04", 1: "FreeMix tests".encode("utf-16le"), 2: "Software Camera".encode("utf-16le"), 3: "SW-CAM-1".encode("utf-16le")}
chosen = [1, 666666]


def probe():
    w, h, interval, _ = FORMATS[chosen[0]]
    return struct.pack("<HBBIHHHHHIIIBBBB", 1, chosen[0], 1, interval, 0, 0, 0, 0, 0, w * h * 2, PAYLOAD, 48000000, 3, 0, 0, 0)


def answer(kind, request, value, index, length, data):
    """The data of a control request, or None for a stall."""
    if kind == 0x80 and request == 6:
        what, n = value >> 8, value & 255
        if what == 1: return DEVICE
        if what == 2: return CONFIG
        if what == 3 and n in STRINGS: return bytes([len(STRINGS[n]) + 2, 3]) + STRINGS[n]
        return None
    if kind & 0x60 == 0: return {0: b"\0\0", 8: b"\1", 10: b"\0"}.get(request, b"" if not kind & 0x80 else None)
    if kind & 0x60 == 0x20 and index & 255 == 1 and value >> 8 in (1, 2):
        if request == 1:
            if data[2] in FORMATS: chosen[0] = data[2]
            return b""
        return {0x85: struct.pack("<H", 34), 0x86: b"\3"}.get(request, probe())
    return None


def exact(s, n):
    out = b""
    while len(out) < n:
        got = s.recv(n - len(out))
        if not got: sys.exit(0)
        out += got
    return out


# Two ends of one connection: the kernel gets one, this program keeps the other.
door = socket.socket(); door.bind(("127.0.0.1", 0)); door.listen(1)
mine = socket.create_connection(door.getsockname()); theirs, _ = door.accept(); door.close()
for s in (mine, theirs): s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
open("/sys/devices/platform/vhci_hcd.0/attach", "w").write("%d %d %d %d" % (PORT, theirs.fileno(), 0x10002, 3))
theirs.close()


def unplug(*_):
    try: open("/sys/devices/platform/vhci_hcd.0/detach", "w").write(str(PORT))
    finally: os._exit(0)


signal.signal(signal.SIGTERM, unplug)
print("plugged in", flush=True)
waiting, parts, fid, due = [], [], 0, 0.0   # requests of the kernel; payloads of the picture that is being sent


def reply(seq, status, data=b"", count=None):
    mine.sendall(struct.pack(">IIIII iIIII 8x", 3, seq, 0, 0, 0, status, len(data) if count is None else count, 0, 0, 0) + data)


def load():
    """The next picture in payloads, when it is due."""
    global parts, fid, due
    now = time.monotonic()
    if parts or now < due or os.path.exists(DIR + "/mute"): return
    _, _, interval, picture = FORMATS[chosen[0]]
    step = PAYLOAD - 2
    parts = [bytes([2, 0x80 | fid | (2 if k + step >= len(picture) else 0)]) + picture[k:k + step] for k in range(0, len(picture), step)]
    fid ^= 1; due = max(due + interval / 1e7, now)


def isochronous(seq, packets, start):
    """One request of `packets` microframes: whatever is ready goes out, the others are empty."""
    load()
    data, table = [], b""
    for k in range(len(packets)):
        one = parts.pop(0) if parts else b""
        data.append(one); table += struct.pack(">IIIi", packets[k][0], packets[k][1], len(one), 0)
    data = b"".join(data)
    mine.sendall(struct.pack(">IIIII iIIII 8x", 3, seq, 0, 0, 0, 0, len(data), start, len(packets), 0) + data + table)


clock = 0.0
while True:
    now = time.monotonic()
    if ISO:
        # The bus keeps the time: a request of n packets lasts n times 125 microseconds.
        clock = max(clock, now - 0.05)
        while waiting and clock <= now:
            seq, packets, start = waiting.pop(0)
            isochronous(seq, packets, start); clock += len(packets) * 125e-6
    else:
        if waiting: load()
        while parts and waiting:
            seq, room = waiting.pop(0)
            reply(seq, 0, parts.pop(0)[:room])
    if not select.select([mine], [], [], 0.001 if ISO and waiting else 0.01)[0]: continue
    head = exact(mine, 48)
    command, seq, _, inward, ep = struct.unpack(">IIIII", head[:20])
    if command == 2:
        gone = struct.unpack(">I", head[20:24])[0]
        held = [w for w in waiting if w[0] == gone]
        waiting = [w for w in waiting if w[0] != gone]
        if not waiting: parts = []
        mine.sendall(struct.pack(">IIIII i 24x", 4, seq, 0, 0, 0, -104 if held else 0))
        continue
    length = struct.unpack(">I", head[24:28])[0]
    data = exact(mine, length) if not inward and length else b""
    if ep == 1 and inward:
        count = struct.unpack(">i", head[32:36])[0]
        if ISO: waiting.append((seq, [struct.unpack(">II", exact(mine, 16)[:8]) for _ in range(count)], struct.unpack(">I", head[28:32])[0]))
        else: waiting.append((seq, length))
        continue
    kind, request, value, index, size = struct.unpack("<BBHHH", head[40:48])
    got = answer(kind, request, value, index, size, data)
    if got is None: reply(seq, -32)
    elif inward: reply(seq, 0, got[:min(size, length)])
    else: reply(seq, 0, count=length)
