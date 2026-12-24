"""Can what an OMT source sends be stored as it comes? Takes libomtnet's own
frames off the wire, puts them untouched into an AVI with FourCC VMX1, and has
FFmpeg play it. Says what of each kind of picture survives."""
import os, socket, struct, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
from omt_show import *


def take(port, count):
    frames, shape = [], None
    with socket.create_connection(("127.0.0.1", port)) as s:
        hello = b'<OMTSubscribe Video="true" />'
        s.sendall(struct.pack("<BBqHI", 1, 1, 0, 0, len(hello)) + hello)
        f = s.makefile("rb")
        while len(frames) < count:
            _, kind, _, extra, size = struct.unpack("<BBqHI", f.read(16))
            data = f.read(size)
            if kind == 2:
                codec, w, h, num, den, _, flags, _ = struct.unpack("<4sIIIIfII", data[:32])
                shape = codec.decode(), w, h, num, den, flags
                frames.append(data[32:len(data) - extra])
    return shape, frames


def avi(path, shape, frames):
    codec, w, h, num, den, _ = shape
    def chunk(name, body):
        return name + struct.pack("<I", len(body)) + body + b"\0" * (len(body) % 2)
    top = max(map(len, frames))
    strh = b"vids" + codec.encode() + struct.pack("<IHHIIIIIIII4H", 0, 0, 0, 0, den, num, 0, len(frames), top, 0xFFFFFFFF, 0, 0, 0, w, h)
    strf = struct.pack("<IiiHH4sIiiII", 40, w, h, 1, 24, codec.encode(), w * h * 3, 0, 0, 0, 0)
    head = struct.pack("<14I", 1000000 * den // num, 0, 0, 0x10, len(frames), 0, 1, top, w, h, 0, 0, 0, 0)
    lists = chunk(b"LIST", b"hdrl" + chunk(b"avih", head) + chunk(b"LIST", b"strl" + chunk(b"strh", strh) + chunk(b"strf", strf)))
    body, index = b"movi", b""
    for f in frames:
        index += b"00dc" + struct.pack("<III", 0x10, len(body), len(f))
        body += chunk(b"00dc", f)
    with open(path, "wb") as out:
        out.write(chunk(b"RIFF", b"AVI " + lists + chunk(b"LIST", body) + chunk(b"idx1", index)))


print("  " + subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout.split("\n")[0])
WANT = [218, 160, 141, 130, 70, 60, 40, 30]
for name, words, plays in [("8 bits", ["kind=uyvy"], True), ("interlaced", ["kind=uyvy-i", "h=1080", "w=1920"], False), ("10 bits", ["kind=p216"], None), ("transparency", None, None)]:
    if words is None:
        # Our own sender, whose streams libvmx decodes to the same bytes (omt_interop.sh).
        source = Process("keyed", [BIN + "/freemix-omt-probe", "send", "--port", "6420", "--mode", "vmx-alpha", "--width", "1280", "--height", "720", "--seconds", "20"])
        until(lambda: "ready" in source.text())
        shape, frames = take(6420, 60)
    else:
        source = Peer("play", "Stored", "seconds=20", *words)
        shape, frames = take(source.port(), 60)
    source.stop()
    path = WORK + "/stored.avi"
    avi(path, shape, frames)
    w, h = shape[1:3]
    r = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "yuv422p", "-"], capture_output=True)
    size, got, numbers, worst = w * h * 2, len(r.stdout) // (w * h * 2), [], 0
    for n in range(got):
        row = r.stdout[n * size + 16 * w:n * size + 17 * w]
        numbers.append(int("".join("1" if row[(b * 2 + 1) * w // 64] > 126 else "0" for b in range(16)), 2))
        bars = r.stdout[n * size + h * 3 // 4 * w:][:w]
        worst = max(worst, *(abs(bars[(b * 2 + 1) * w // 16] - v) for b, v in enumerate(WANT)))
    kept = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
    whole = got == len(frames) and all(b - a == 1 for a, b in zip(numbers, numbers[1:]))
    said = r.stderr.decode(errors="replace").strip().split("\n")[0][:120]
    print("MEASURED %s: %s, FFmpeg plays %d of %d frames, %s, bars off by %d at most, as %s, %d Mbit/s%s" % (name, shape, got, len(frames), "all in order" if whole else "no numbers to follow" if words is None else "not in order", worst, kept or "nothing", sum(map(len, frames)) * 8 * shape[3] / shape[4] / len(frames) / 1e6, " | " + said if said else ""))
    if plays is not None:
        check("FFmpeg %s an untouched %s stream" % ("plays" if plays else "refuses", name), (whole and worst <= 3) == plays)
finish()
