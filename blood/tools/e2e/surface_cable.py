"""Plays recorded controller sessions into freemix-surface-probe over pseudo-terminals.

A pseudo-terminal in raw mode stands in for /dev/snd/midiC1D0: real file
descriptors, non-blocking reads and writes, and a real hang-up. It is not a
MIDI device, and nothing here has met ALSA. This script shares no code with
FreeMix; levels are recomputed here from the fader positions.
"""
import json, os, subprocess, sys, threading, time, tty

probe, work = sys.argv[1], sys.argv[2]
devices, cards = work + "/snd", work + "/asound"
os.makedirs(devices); os.makedirs(cards + "/card1")
NODE = devices + "/midiC1D0"
LOW, HIGH = -60000, 12000


def say(ok, text):
    print(("PASS " if ok else "FAIL ") + text, flush=True)
    if not ok:
        os._exit(1)


class Desk:
    """One plugged-in controller. Collects everything written to it."""

    def __init__(self):
        self.master, slave = os.openpty()
        tty.setraw(slave)
        self.heard = bytearray()
        self.stamps = []
        self.reading = True
        self.slave = slave  # held until the probe has it open
        if os.path.lexists(NODE):
            os.remove(NODE)
        os.symlink(os.ttyname(slave), NODE)
        with open(cards + "/card1/midi0", "w") as f:
            f.write("Desk\n\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\n")
        threading.Thread(target=self.listen, daemon=True).start()

    def listen(self):
        while True:
            if not self.reading:
                time.sleep(0.005)
                continue
            try:
                part = os.read(self.master, 4096)
            except OSError:
                return
            if not part:
                return
            self.stamps.append((time.monotonic(), len(self.heard)))
            self.heard += part

    def play(self, data):
        while data:
            data = data[os.write(self.master, data):]

    def unplug(self):
        os.remove(cards + "/card1/midi0")
        os.remove(NODE)
        os.close(self.slave)
        os.close(self.master)


def bend(channel, value):
    return bytes([0xE0 | channel, value & 127, value >> 7])


def gain(value):
    return -96000 if value == 0 else round(LOW + value / 16383 * (HIGH - LOW))


def messages(raw):
    """Splits what was heard. Only whole pitch bends are allowed."""
    assert len(raw) % 3 == 0, "a message was cut"
    out = []
    for i in range(0, len(raw), 3):
        assert raw[i] & 0xF0 == 0xE0 and raw[i + 1] < 128 and raw[i + 2] < 128, raw[i:i + 3].hex()
        out.append((raw[i] & 15, raw[i + 1] | raw[i + 2] << 7))
    return out


with open(work + "/surface.json", "w") as f:
    json.dump({"version": 1, "devices": [{"id": "desk", "midi": "Desk"}], "faders": [
        {"device": "desk", "control": "bend.1", "target": "strip.1", "motor": True, "touch": "note.1.104"},
        {"device": "desk", "control": "bend.2", "target": "strip.2", "motor": True, "touch": "note.1.105"}]}, f)

lines, seen = [], threading.Condition()
run = subprocess.Popen([probe, "run", work + "/surface.json", devices, cards, "12000"], stdout=subprocess.PIPE, text=True)


def collect():
    for raw in run.stdout:
        with seen:
            lines.append((time.monotonic(), json.loads(raw)))
            seen.notify_all()


threading.Thread(target=collect, daemon=True).start()


def wait(kind, count, seconds=3):
    end = time.monotonic() + seconds
    with seen:
        while sum(1 for _, row in lines if row["kind"] == kind) < count:
            if not seen.wait(max(0, end - time.monotonic())) and time.monotonic() >= end:
                return False
    return True


def last_gain(target):
    found = [row["gain_millidb"] for _, row in lines if row["kind"] == "gain" and row["target"] == target]
    return found[-1] if found else None


def ride(desk, points, running=False):
    """One message a millisecond, by the clock."""
    start = time.monotonic()
    for i, value in enumerate(points):
        while time.monotonic() < start + i / 1000:
            time.sleep(0.0002)
        data = bend(0, value)
        if i % 7 == 3:
            data = data[:1] + b"\xf8" + data[1:2] + b"\xfe" + data[2:]  # clock inside a message
        if running and i:
            data = data[1:]
        desk.play(data)
    return time.monotonic() - start


time.sleep(0.4)
say(not any(row["kind"] == "connected" for _, row in lines), "no device, and the program waits for one")
desk = Desk()
say(wait("connected", 1), "a device that appears is found by its name")
time.sleep(0.3)
say(messages(desk.heard) and {c for c, _ in messages(desk.heard)} == {0, 1}, "both motors are told the level of a new device")

desk.heard.clear()
desk.play(bytes([0x90, 104, 127]))
points = [round(i * 16383 / 999) for i in range(1000)]
took = ride(desk, points, running=True)
time.sleep(0.2)
gains = [(t, row) for t, row in lines if row["kind"] == "gain" and row["target"] == 1]
say(took < 1.3 and last_gain(1) == gain(16383), "a 1 kHz ride with running status and clock bytes ends at the exact level (%d messages in %.2f s, %d levels)" % (len(points), took, len(gains)))
say(all(a[1]["gain_millidb"] <= b[1]["gain_millidb"] for a, b in zip(gains, gains[1:])) and len(gains) <= took * 1000 / 16 + 4, "levels only rise, at most one a frame")
heard = messages(desk.heard)
say(all(c == 1 for c, _ in heard) and heard[-1][1] == 16383, "the touched motor gets nothing, the other one ends at the same position (%d messages)" % len(heard))

# System exclusive data, garbage and a cut message do not disturb the next move.
desk.play(b"\xf0\x00\x00\x66\x14\x01" + bytes(3000) + b"\xf7" + b"\x05\x06\xf4\xe0\x01" + b"\x90\x68")
desk.play(bend(0, 8000))
time.sleep(0.2)
say(last_gain(1) == gain(8000), "after system exclusive data and garbage the next move counts")

# A device that stops reading. Its queue is first filled with other messages,
# so that the program really cannot write: what waits is replaced by the newest.
desk.reading = False
time.sleep(0.05)
mark = len(desk.heard)
os.set_blocking(desk.slave, False)
filler = 0
try:
    while filler < 1 << 20:
        filler += os.write(desk.slave, bend(5, 1))
except BlockingIOError:
    pass
desk.play(bytes([0x90, 104, 127]))
for k in range(3):
    ride(desk, [round(8000 + 4000 * (i % 200) / 200) for i in range(400)])
desk.play(bend(0, 3000))
time.sleep(0.3)
desk.reading = True
time.sleep(0.6)
raw = bytes(desk.heard[mark:])
late = messages(raw[filler:])
say(filler > 1000 and late[-1] == (1, 3000) and len(late) <= 2, "after 1.5 s without reading it gets the newest position and no history: %s" % late)

# Pulled out in the middle of a ride, then put back.
ride(desk, [3000 + i * 10 for i in range(300)])
desk.play(b"\xe0\x01")
desk.unplug()
say(wait("disconnected", 1), "an unplugged device is noticed")
before = last_gain(1)
time.sleep(0.3)
desk = Desk()
say(wait("connected", 2), "the device that returns is used again")
time.sleep(0.3)
heard = messages(desk.heard)
at = round((before - LOW) / (HIGH - LOW) * 16383)
say({c for c, _ in heard} == {0, 1} and all(abs(v - at) <= 1 for _, v in heard), "both motors go back to the show's level, and nothing older is sent")
say(last_gain(1) == before, "the half message from before moved nothing")
desk.play(bytes([0x90, 104, 127]) + bend(0, 12000))
time.sleep(0.2)
say(last_gain(1) == gain(12000), "a ride goes on after the return")

run.wait(15)
time.sleep(0.1)
end = lines[-1][1]
say(end["kind"] == "end" and end["lost"] == 0 and end["dropped"] == 0 and end["unsent"] == 0 and end["replaced"] > 50, "nothing was lost or dropped: %s" % json.dumps(end))
