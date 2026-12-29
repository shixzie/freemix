#!/usr/bin/python3 -I
"""A USB camera made of software, for uvc_kernel.sh. It plugs itself into the kernel's virtual USB host controller (vhci_hcd,
the protocol of Documentation/usb/usbip_protocol.rst), so the kernel's own uvcvideo driver finds and drives it like a real one.
Its descriptors follow the USB Video Class 1.1 papers. Pictures: YUYV 320x180 at 15/s and MJPEG 160x120 at 5/s, over a bulk pipe
or, with `iso`, over an isochronous one, as nearly every camera does it: 8000 packets a second of at most 3 KiB, of which each is
delivered once or never.

Usage: uvc_usbip.py DIR [iso] [cached|live]. DIR holds a.yuyv and b.jpg; while DIR/mute exists no picture is sent. SIGTERM pulls
the plug. With `cached` or `live` the camera has motors for pan, tilt, zoom and focus. A `live` one tells the kernel that its values
change by themselves, so each reading comes from the motor; of a `cached` one the kernel repeats the last value written. Orders go
to DIR/orders and the motors' true places to DIR/motors, a line of JSON each. DIR/motor.json may set `speed` (the units a second of
pan and tilt), `short` (they rest so many units before the place), `answer_ms` (the time that each request takes), `apart` (an
order that sends pan and tilt both somewhere new is stalled, and goes to DIR/refused instead), `asleep` (the same for every order
for pan and tilt), `deaf` (every question for their place is stalled), `dark` (the numbers of the requests that are stalled for all
motors) and `reason` (the number that the camera gives when the kernel asks why it stalled; without it that question is stalled too).
"""
import json, os, select, signal, socket, struct, sys, time

DIR = sys.argv[1]
ISO = "iso" in sys.argv[2:]
MOTORS = next((x for x in sys.argv[2:] if x in ("cached", "live")), None)
PORT, PAYLOAD = 0, 3072 if ISO else 16384
YUYV, JPEG = open(DIR + "/a.yuyv", "rb").read(), open(DIR + "/b.jpg", "rb").read()
FORMATS = {1: (320, 180, 666666, YUYV), 2: (160, 120, 2000000, JPEG)}


def cs(sub, body): return bytes([len(body) + 3, 0x24, sub]) + body


def frame(sub, w, h, interval, size): return cs(sub, struct.pack("<BBHHIIIIBI", 1, 0, w, h, size * 80, size * 8 * 10000000 // interval, size, interval, 1, interval))


# Which controls the camera terminal has: focus, zoom, pan with tilt, and autofocus.
HAS = (1 << 5 | 1 << 9 | 1 << 11 | 1 << 17 if MOTORS else 0).to_bytes(3, "little")
units = cs(2, struct.pack("<BHBBHHHB3s", 1, 0x0201, 0, 0, 0, 0, 0, 3, HAS)) + cs(3, struct.pack("<BHBBB", 2, 0x0101, 0, 1, 0))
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


class Motor:
    """One axis. It travels to the last place asked for at its own speed; `now` is where it truly is."""
    def __init__(self, low, high, step, at, speed=None):
        self.low, self.high, self.step, self.first, self.speed = low, high, step, at, speed
        self.start = self.goal = at; self.since = 0.0

    def now(self):
        if self.speed is None: return self.goal
        way = self.goal - self.start
        gone = int(min(abs(way), (time.monotonic() - self.since) * tuning("speed", self.speed)))
        return self.start + (gone if way > 0 else -gone)

    def go(self, place):
        self.start, self.since = self.now(), time.monotonic()
        short = tuning("short", 0) if self.speed else 0
        self.goal = place - max(-short, min(short, place - self.start))


def tuning(name, usual):
    try: return json.load(open(DIR + "/motor.json")).get(name, usual)
    except (OSError, ValueError): return usual


# Selector: the format of its data and its motors. Pan and tilt are ONE control of the USB Video Class, in seconds of arc.
AXES = {0x0D: ("<ii", [Motor(-360000, 360000, 3600, 0, 36000), Motor(-108000, 108000, 3600, 0, 36000)]), 0x0B: ("<H", [Motor(100, 500, 1, 100)]),
        0x06: ("<H", [Motor(0, 250, 5, 50)]), 0x08: ("<B", [Motor(0, 1, 1, 0)])} if MOTORS else {}


def note(name, row):
    with open(DIR + "/" + name, "a") as f: f.write(json.dumps(dict(row, at=round(time.monotonic(), 4))) + "\n")


def motors(request, selector, data):
    if selector not in AXES: return None
    form, axes = AXES[selector]
    time.sleep(tuning("answer_ms", 0) / 1000)
    if request in tuning("dark", []): return None
    if request == 1:
        places = struct.unpack(form, data[:struct.calcsize(form)])
        row = {"selector": selector, "to": list(places), "from": [a.now() for a in axes]}
        # For an axis that it is not asked to move, the kernel sends the last order or the place that it has just read.
        new = [min(abs(p - a.now()), abs(p - a.goal)) > a.step / 2 for a, p in zip(axes, places)]
        if selector == 0x0D and (tuning("asleep", False) or all(new) and tuning("apart", False)): note("refused", row); return None
        note("orders", row)
        for axis, place in zip(axes, places): axis.go(place)
        return b""
    if request == 0x86: return bytes([3 | (8 if MOTORS == "live" else 0)])   # GET and SET, and "changes by itself"
    if request == 0x85: return struct.pack("<H", struct.calcsize(form))
    if request == 0x81 and selector == 0x0D and tuning("deaf", False): return None
    pick = {0x81: Motor.now, 0x82: lambda a: a.low, 0x83: lambda a: a.high, 0x84: lambda a: a.step, 0x87: lambda a: a.first}.get(request)
    return struct.pack(form, *map(pick, axes)) if pick else None


def answer(kind, request, value, index, length, data):
    """The data of a control request, or None for a stall."""
    if kind == 0x80 and request == 6:
        what, n = value >> 8, value & 255
        if what == 1: return DEVICE
        if what == 2: return CONFIG
        if what == 3 and n in STRINGS: return bytes([len(STRINGS[n]) + 2, 3]) + STRINGS[n]
        return None
    if kind & 0x60 == 0: return {0: b"\0\0", 8: b"\1", 10: b"\0"}.get(request, b"" if not kind & 0x80 else None)
    if kind & 0x60 == 0x20 and index == 0x0100: return motors(request, value >> 8, data)
    if (kind, request, value, index) == (0xA1, 0x81, 0x0200, 0) and tuning("reason", None): return bytes([tuning("reason", None)])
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


clock, shown = 0.0, 0.0
while True:
    now = time.monotonic()
    if MOTORS and now >= shown:
        shown = now + 0.05
        with open(DIR + "/motors.new", "w") as f: json.dump({"%02x" % k: [a.now() for a in v[1]] for k, v in AXES.items()}, f)
        os.replace(DIR + "/motors.new", DIR + "/motors")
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
