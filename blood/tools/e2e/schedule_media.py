"""Clips that say on every frame which clip and frame they are, and the reading of them back.
The top band holds 32 cells: 8 bits of clip, 12 of frame, 12 of check. The digits below are for people.
A 40 ms beep starts at 0.25 s of every clip and again each second."""
import struct, subprocess
from fractions import Fraction

W, H, CELL = 320, 180, 10
BEEP_AT, BEEP_EVERY, BEEP_LONG = 0.25, 1.0, 0.04
RATES = [Fraction(24), Fraction(25), Fraction(30), Fraction(50), Fraction(30000, 1001), Fraction(60000, 1001)]
SOUNDS = [(48000, 2), (44100, 2), (48000, 1), (32000, 1)]
DIGITS = {"0": "111101101101111", "1": "010110010010111", "2": "111001111100111", "3": "111001111001111", "4": "101101111001001",
          "5": "111100111001111", "6": "111100111101111", "7": "111001001001001", "8": "111101111101111", "9": "111101111001111"}


def checksum(clip, frame):
    return (clip * 977 + frame * 2311 + 1234) & 0xfff


def header_cells(clip, frame):
    value = clip << 24 | frame << 12 | checksum(clip, frame)
    return bytes(value >> (31 - i) & 1 for i in range(32))


def read_header(cells):
    if len(cells) != 32:
        return None
    value = int("".join("1" if c > 128 else "0" for c in cells), 2)
    clip, frame = value >> 24, value >> 12 & 0xfff
    whole = all(c < 70 or c > 185 for c in cells) and value & 0xfff == checksum(clip, frame)
    return (clip, frame) if whole else None


def picture(clip, frame):
    band = b"".join((b"\xeb" if bit else b"\x10") * CELL for bit in header_cells(clip, frame))
    rows = [band] * 20
    body = [bytearray([64 + clip * 3]) * W for _ in range(H - 20)]
    for line, (text, size, top) in enumerate([("%02d" % clip, 12, 10), ("%03d" % frame, 10, 90)]):
        for d, digit in enumerate(text):
            for k, on in enumerate(DIGITS[digit]):
                if on == "1":
                    x, y = 30 + d * size * 4 + k % 3 * size, top + k // 3 * size
                    for row in body[y:y + size]:
                        row[x:x + size] = b"\xeb" * size
    return b"".join(rows) + b"".join(map(bytes, body))


class Clip:
    def __init__(self, number, folder):
        self.number = number
        self.rate = RATES[number % len(RATES)]
        self.hz, self.channels = SOUNDS[number % len(SOUNDS)]
        seconds = 1.3 + (number * 7 % 12) * 0.12
        self.frames = round(seconds * self.rate)
        self.seconds = float(self.frames / self.rate)
        self.path = "%s/clip%02d.mp4" % (folder, number)
        sound = bytearray()
        for i in range(round(self.seconds * self.hz)):
            t = i / self.hz
            on = t >= BEEP_AT and (t - BEEP_AT) % BEEP_EVERY < BEEP_LONG
            level = 16000 if on and int(t * 2000) % 2 else -16000 if on else 0
            sound += struct.pack("<h", level) * self.channels
        with open(self.path + ".pcm", "wb") as f:
            f.write(sound)
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(self.rate), "-i", "-",
                        "-f", "s16le", "-ar", str(self.hz), "-ac", str(self.channels), "-i", self.path + ".pcm",
                        "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "12", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", self.path],
                       input=b"".join(picture(number, n) for n in range(self.frames)), check=True)
        subprocess.run(["rm", self.path + ".pcm"], check=True)


def read_pictures(path):
    """One (clip, frame) for each picture of a recording, or None where no clip is whole."""
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=%d:%d:in_range=auto:out_range=full" % (W, H),
                          "-pix_fmt", "gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], capture_output=True).stdout
    out, size = [], W * H
    for at in range(0, len(raw) - size + 1, size):
        row = raw[at + 10 * W:at + 11 * W]
        cells = [sum(row[i * CELL + 3:i * CELL + 7]) / 4 for i in range(32)]
        out.append(read_header(cells))
    return out


def read_sound(path):
    """48 kHz mono float samples from the recording's first audio track."""
    return subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"], capture_output=True).stdout


def beep_times(raw):
    """The second from the first sample at which each beep starts."""
    out, quiet = [], 48000
    for i, (v,) in enumerate(struct.iter_unpack("<f", raw[:len(raw) // 4 * 4])):
        if abs(v) > 0.05:
            if quiet > 4800:
                out.append(i / 48000)
            quiet = 0
        else:
            quiet += 1
    return out


def read_beeps(path):
    raw = read_sound(path)
    return beep_times(raw), len(raw) / 4 / 48000
