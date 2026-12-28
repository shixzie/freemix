"""Pictures that carry their own number and sound that says when it belongs, and the reading of both.
A band at the top holds 40 cells: 8 bits of source, 16 of frame, 16 of check. Every 30th frame is flashed
and a 40 ms burst starts with it. Titles and stingers may cover the rest of the picture, not the band."""
import array, math, os, subprocess, threading

W, H, CELL, FPS, RATE = 320, 180, 8, 30, 48000
LENGTH = 7680            # frames of a clip: 256 s, a whole number of AAC blocks, so a loop loses no sound
TABLE = bytes(48 if v < 80 else 49 if v > 176 else 120 for v in range(256))
REPLAY_RETENTION = 300
REPLAY_INTERVAL = 200
REPLAY_MARK = 6


def replay_mib(width, height, seconds, pace):
    """Size the two camera stores from replay_io/format.blood, including pinned events."""
    # Each segment has two 64-byte blocks besides the frame headers. Allow
    # even a one-picture segment after a dropout, plus stereo f32 audio.
    per_second = (width * height * 4 + 3 * 64) * FPS + RATE * 2 * 4
    # Keep both edges of an event (two-second segments) and one second
    # for the operator's round trip. Events may outlive the rolling window.
    captures = math.ceil(seconds / (REPLAY_INTERVAL * pace))
    retained = REPLAY_RETENTION + 4 + captures * (REPLAY_MARK + 4 + 1)
    return max(4096, (2 * per_second * retained + (1 << 20) - 1) >> 20)


def checksum(source, frame):
    return (source * 977 + frame * 40503 + 12345) & 0xffff


def picture(source, frame):
    value = source << 32 | frame << 16 | checksum(source, frame)
    band = b"".join((b"\xeb" if value >> (39 - i) & 1 else b"\x10") * CELL for i in range(40))
    shade = 40 + source * 23 % 120
    # Something always moves, so that the encoders have work.
    row = bytes((shade + (x + frame * 2) % 64) for x in range(W))
    lit = b"\xeb" * 60
    out = [band] * 12
    for y in range(12, H):
        out.append(row[:130] + lit + row[190:] if frame % FPS < 3 and 60 < y < 110 else row)
    return b"".join(out)


def make_clip(path, source, frames=LENGTH, size="1280x720", video=("-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency", "-b:v", "1500k", "-maxrate", "2000k", "-bufsize", "2000k", "-g", "30", "-pix_fmt", "yuv420p")):
    beep = "aevalsrc='0.6*cos(2*PI*1000*t)*lt(mod(t,1),0.04)|0.6*cos(2*PI*1000*t)*lt(mod(t,1),0.04)':s=%d:d=%r" % (RATE, frames / FPS)
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H),
                          "-r", str(FPS), "-i", "pipe:0", "-f", "lavfi", "-i", beep, "-vf", "scale=%s:flags=neighbor:in_range=tv:out_range=tv" % size.replace("x", ":"),
                          *video, "-c:a", "aac", "-b:a", "128k", path], stdin=subprocess.PIPE)
    for n in range(frames):
        p.stdin.write(picture(source, n))
    p.stdin.close()
    if p.wait():
        raise RuntimeError("cannot make " + path)


def codes(path, more=()):
    """(source, frame) of every picture in order, None where no single source shows. Raises if it does not decode whole."""
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-xerror", *more, "-i", path, "-map", "0:v:0", "-vf",
                          "crop=iw:floor(ih/60):0:floor(ih/36),scale=40:1:flags=area,format=gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"],
                         stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    said = []
    reader = threading.Thread(target=lambda: said.append(p.stderr.read()))
    reader.start()
    out = []
    while True:
        row = p.stdout.read(40)
        if len(row) < 40:
            break
        got = None
        try:
            value = int(row.translate(TABLE), 2)
            source, frame = value >> 32, value >> 16 & 0xffff
            if source and value & 0xffff == checksum(source, frame):
                got = (source, frame)
        except ValueError:
            pass
        out.append(got)
    reader.join()
    if p.wait() or said[0].strip():
        raise RuntimeError("%s: %s" % (os.path.basename(path), said[0].decode(errors="replace").strip()[-300:] or "decoder exit"))
    return out


class Sound:
    """The mono sound of a file, on disk, read in pieces."""

    def __init__(self, path, scratch):
        self.path = scratch
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-y", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", str(RATE), "-f", "s16le", scratch], check=True)
        self.length = os.path.getsize(scratch) // 2
        self.file = open(scratch, "rb")

    def part(self, begin, end):
        begin, end = max(0, begin), min(self.length, end)
        self.file.seek(begin * 2)
        return array.array("h", self.file.read(max(0, end - begin) * 2))

    def click(self, about, reach=4800):
        """The sample at which a burst starts within `reach` of `about`, or None. A burst is quiet before and 40 ms long."""
        begin = max(0, about - reach - 960)
        part = self.part(begin, about + reach + 2400)
        blocks = [max(abs(min(part[i:i + 48])), abs(max(part[i:i + 48]))) for i in range(0, len(part) - 47, 48)]
        loud = max(blocks, default=0)
        if loud < 300:
            return None
        level = loud * 0.35
        # The burst nearest to where it should be, among those that start after 10 ms of quiet.
        starts = [i for i in range(10, len(blocks) - 30) if blocks[i] > level and max(blocks[i - 10:i]) < level * 0.5 and min(blocks[i + 5:i + 25]) > level * 0.5]
        found = []
        for i in starts:
            at = next((k for k in range((i - 1) * 48, (i + 1) * 48) if abs(part[k]) > level), None)
            if at is not None and abs(begin + at - about) <= reach:
                found.append(begin + at)
        return min(found, key=lambda s: abs(s - about), default=None)

    def close(self):
        self.file.close()
        os.remove(self.path)


def runs(seen):
    """Unbroken stretches [source, first picture, first frame, length] of one source counting up by one, wrapping at a loop."""
    out = []
    for n, c in enumerate(seen):
        if c is None:
            continue
        if out and out[-1][0] == c[0] and out[-1][1] + out[-1][3] == n and (out[-1][2] + out[-1][3]) % LENGTH == c[1]:
            out[-1][3] += 1
        else:
            out.append([c[0], n, c[1], 1])
    return out


def offsets(seen, sound):
    """(second, source, ms the sound comes after its picture) for every flash that stands well inside a stretch."""
    out = []
    for source, first, frame, length in runs(seen):
        n = first + (-frame) % FPS
        while n < first + length - 4:
            if n >= first + 4:
                want = round(n * RATE / FPS)
                got = sound.click(want)
                if got is not None:
                    out.append((n / FPS, source, (got - want) * 1000 / RATE))
            n += FPS
    return out
