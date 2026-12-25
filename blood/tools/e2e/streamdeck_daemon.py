"""The story behind streamdeck_daemon.sh."""
import base64, faulthandler, fcntl, io, random
import numpy as np
from PIL import Image
from rtc_lib import *

HOLDER = BIN + "/freemix-surface-streamdeck"
VENDOR = 0x0FD9
FAILED = []
CPU = min(os.sched_getaffinity(0))
SHEET = os.environ.get("STREAMDECK_SHEET", "").split(",")
# product: name, columns, rows, side, dials, old protocol
MODELS = {0x60: ("Original", 5, 3, 72, 0, True), 0x80: ("Classic", 5, 3, 72, 0, False), 0x63: ("Mini", 3, 2, 80, 0, True),
          0x6C: ("Xl", 8, 4, 96, 0, False), 0x84: ("Plus", 4, 2, 120, 4, False)}
COLOR = {"dark": (24, 26, 30), "preview": (0, 120, 48), "program": (196, 16, 24), "lit": (224, 150, 0)}


def judge(what, ok, detail=""):
    print("  %s %s%s" % ("ok  " if ok else "FAIL", what, "" if ok or detail == "" else ": %s" % (detail,)), flush=True)
    if not ok:
        FAILED.append(what)


class Unit:
    """What a device of this model does with its reports. It knows nothing of FreeMix's code."""
    def __init__(self, product):
        self.product = product
        self.model, self.columns, self.rows, self.side, self.dials, self.old = MODELS[product]
        self.keys, self.parts, self.pictures, self.log, self.bright = self.columns * self.rows, {}, {}, [], None
        self.down, self.pushed, self.drawn, self.wrong = [0] * self.keys, [0] * self.dials, 0, []

    def place(self, key):
        """The first model counts each row from the right."""
        return key // 5 * 5 + 4 - key % 5 if self.model == "Original" else key

    def feature(self, r):
        want = 17 if self.model == "Original" else 32
        if len(r) != want:
            self.wrong.append("a feature report of %d bytes" % len(r))
        if r[:5] == b"\x05\x55\xaa\xd1\x01" and self.old or r[:2] == b"\x03\x08" and not self.old:
            self.bright = r[5] if self.old else r[2]
            self.log.append("bright %d" % self.bright)
        elif r[:2] == (b"\x0b\x63" if self.old else b"\x03\x02"):
            self.pictures = {}
            self.log.append("reset")
        else:
            self.wrong.append("feature " + r[:8].hex())

    def output(self, r):
        size = 8191 if self.model == "Original" else 1024
        if len(r) != size or r[0] != 2 or r[1] != (1 if self.old else 7):
            self.wrong.append("output of %d bytes, %s" % (len(r), r[:8].hex()))
            return
        if self.old:
            page, last, wire, body = r[2] - (self.model == "Original"), r[4], r[5] - 1, r[16:]
            if self.model == "Original":
                body = body[:7803]      # each report carries half of the 15,606 bytes, and the rest is padding
        else:
            wire, last, count, page = r[2], r[3], r[4] | r[5] << 8, r[6] | r[7] << 8
            body = r[8:8 + count]
        got = self.parts.setdefault(wire, [])
        if page != len(got) or not 0 <= wire < self.keys:
            self.wrong.append("page %d of key %d after %d" % (page, wire, len(got)))
        got.append(body)
        if not last:
            return
        whole = b"".join(self.parts.pop(wire))
        if self.old:
            whole = whole[:int.from_bytes(whole[2:6], "little")]
        try:
            picture = Image.open(io.BytesIO(whole))
        except OSError:
            self.wrong.append("%d bytes for key %d that are no picture" % (len(whole), wire))
            return
        if picture.format != ("BMP" if self.old else "JPEG") or picture.size != (self.side, self.side):
            self.wrong.append("a picture %s %s" % (picture.format, picture.size))
        x = np.asarray(picture.convert("RGB")).astype(int)
        # As the eye sees it on the device.
        x = x if self.model == "Plus" else x.transpose(1, 0, 2) if self.model == "Mini" else x[::-1, ::-1]
        self.pictures = self.pictures | {self.place(wire): x}     # a new one: another thread reads it
        self.drawn += 1

    def color(self, key):
        x = self.pictures.get(key)
        if x is None:
            return "none"
        edge = np.median(np.concatenate([x[0], x[-1], x[:, 0], x[:, -1]]), 0)
        return next((n for n, c in COLOR.items() if np.abs(edge - c).max() <= 6), str(edge))

    def ink(self, key):
        """Where the letters are."""
        x = self.pictures[key]
        return np.abs(x - np.median(x.reshape(-1, 3), 0)).max(2) > 90

    def state(self):
        wire = [self.down[self.place(k)] for k in range(self.keys)]
        return bytes([1, *wire]) if self.old else bytes([1, 0, self.keys, 0, *wire])

    def press(self, key, down):
        self.down[key] = int(down)
        self.play(self.state())

    def turn(self, dial, steps):
        self.play(bytes([1, 3, 5, 0, 1, *[steps & 255 if d == dial else 0 for d in range(4)]]))

    def push(self, dial, down):
        self.pushed[dial] = int(down)
        self.play(bytes([1, 3, 5, 0, 0, *self.pushed]))


# uhid keeps 32 events and drops the rest ("Output queue is full" in the kernel's log), where a USB device makes the
# writer wait. So a process of its own does nothing but empty it.
# It runs in real time on the CPU to which `Link` ties the program, so that it goes first after each report.
PUMP = r"""
#define _GNU_SOURCE
#include <pthread.h>
#include <sched.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>
#include <semaphore.h>
#define SLOTS 8192
static struct { uint16_t size; unsigned char bytes[4380]; } *slot;
static sem_t full;
static void *hand_on(void *none) {
    for (unsigned n = 0;; n = (n + 1) % SLOTS) {
        while (sem_wait(&full)) {}
        size_t left = 2 + slot[n].size;
        char *at = (char *)&slot[n];
        while (left) { ssize_t did = write(1, at, left); if (did <= 0) _exit(0); at += did; left -= did; }
    }
    return none;
}
int main(int argc, char **argv) {
    struct sched_param first = { 10 };
    pthread_t other;
    slot = calloc(SLOTS, sizeof *slot);
    for (size_t i = 0; i < SLOTS; i++) slot[i].size = 1;       /* no page is new later */
    sem_init(&full, 0, 0);
    pthread_create(&other, 0, hand_on, 0);
    cpu_set_t one;
    CPU_ZERO(&one);
    CPU_SET(atoi(argv[1]), &one);
    if (sched_setaffinity(0, sizeof one, &one) || sched_setscheduler(0, SCHED_FIFO, &first)) (void)!write(1, "-", 1);
    else if (write(1, "+", 1) != 1) return 1;
    for (unsigned n = 0;; n = (n + 1) % SLOTS) {
        unsigned char *b = slot[n].bytes;
        ssize_t got = read(0, b, sizeof slot[n].bytes);
        uint32_t kind; uint16_t size;
        if (got < 4) return 0;
        memcpy(&kind, b, 4);
        if (kind == 6) { memcpy(&size, b + 4100, 2); got = 4 + size; }
        if (kind == 13) { memcpy(&size, b + 10, 2); got = 12 + size; }
        slot[n].size = got;
        sem_post(&full);
    }
}
"""


class Kernel(Unit):
    """Behind a hidraw node of the kernel."""
    def __init__(self, product, name="Elgato Stream Deck", serial="FM1"):
        super().__init__(product)
        self.name, self.gone = name, False
        self.fd = os.open("/dev/uhid", os.O_RDWR | os.O_CLOEXEC)
        def rows(kind, number, size):       # vendor-defined bytes
            return bytes([0x85, number, 0x96, *(size - 1).to_bytes(2, "little"), 0x09, 1, kind, 2])
        body = bytes([0x06, 0, 0xFF, 0x09, 1, 0xA1, 1, 0x15, 0, 0x26, 0xFF, 0, 0x75, 8]) + rows(0x81, 1, 512) + rows(0x91, 2, 1024)
        for number in ((5, 11) if self.old else (3,)):
            body += rows(0xB1, number, 32)
        body += b"\xC0"
        self.say(11, struct.pack("<128s64s64sHHIIII4096s", name.encode(), b"freemix", serial.encode(), len(body), 3, VENDOR, product, 0x100, 0, body))
        self.pump = subprocess.Popen([WORK + "/pump", str(CPU)], stdin=self.fd, stdout=subprocess.PIPE, bufsize=-1)
        fcntl.fcntl(self.pump.stdout, 1031, 1 << 20)    # F_SETPIPE_SZ
        if self.pump.stdout.read(1) != b"+":
            raise Failed("this machine lets no program run in real time, so uhid would lose reports")
        self.worker = threading.Thread(target=self.serve, daemon=True)
        self.worker.start()

        def node():
            for n in os.listdir("/sys/class/hidraw"):
                try:
                    with open("/sys/class/hidraw/%s/device/uevent" % n) as f:
                        text = f.read()
                except OSError:
                    continue
                if "HID_UNIQ=%s\n" % serial in text and "%08X:%08X" % (VENDOR, product) in text and os.path.exists("/dev/" + n):
                    self.node = "/dev/" + n
                    return True
        wait("the kernel makes a hidraw node", 10, node, 0.05)

    def say(self, kind, body):
        os.write(self.fd, struct.pack("<I", kind) + body)

    def serve(self):
        while head := self.pump.stdout.read(2):
            e = self.pump.stdout.read(struct.unpack("<H", head)[0])
            kind = struct.unpack_from("<I", e)[0]
            if kind == 6:
                self.output(e[4:])
            elif kind == 13:
                ask, number, sort, size = struct.unpack_from("<IBBH", e, 4)
                self.feature(e[12:])
                self.say(14, struct.pack("<IH", ask, 0))
            elif kind == 9:
                self.say(10, struct.pack("<IHH4096s", struct.unpack_from("<I", e, 4)[0], 5, 0, b""))

    def play(self, report):
        self.say(12, struct.pack("<H4096s", 512, report))

    def unplug(self):
        self.gone = True
        self.pump.kill()
        self.pump.wait()
        self.worker.join()
        self.say(1, b"")
        os.close(self.fd)


class Pipes(Unit):
    def __init__(self, product):
        super().__init__(product)
        self.ways = [WORK + "/deck-in", WORK + "/deck-out"]
        for w in self.ways:
            if os.path.exists(w):
                os.remove(w)
            os.mkfifo(w)

    def open(self):
        self.to = open(self.ways[0], "wb", buffering=0)
        self.came = open(self.ways[1], "rb")
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while head := self.came.read(3):
            body = self.came.read(head[1] | head[2] << 8)
            {b"O": self.output, b"F": self.feature}[head[:1]](body)

    def play(self, report):
        self.to.write(b"R" + len(report).to_bytes(2, "little") + report)


def words(key, text):
    raw = text.encode()
    return bytes([0xF0, 0x7D, 0x46, 0x4D, 1, key, *[n for b in raw for n in (b >> 4, b & 15)], 0xF7])


class Link:
    """The holder alone, spoken to as the daemon does."""
    def __init__(self, unit):
        if isinstance(unit, Kernel):
            args = ["run", unit.node]
        else:
            args = ["stand-in", str(unit.product), *unit.ways]
        self.child = subprocess.Popen([HOLDER, *args], stdin=subprocess.PIPE, stdout=subprocess.PIPE, bufsize=0,
                                      preexec_fn=lambda: isinstance(unit, Kernel) and os.sched_setaffinity(0, {CPU}))
        if isinstance(unit, Pipes):
            unit.open()
        self.seen, self.alive = b"", 0
        threading.Thread(target=self.hear, daemon=True).start()

    def hear(self):
        while got := self.child.stdout.read(4096):
            self.alive += got.count(0xFE)
            self.seen += got.replace(b"\xFE", b"")

    def heard(self, want):
        end = time.monotonic() + 3
        while time.monotonic() < end and len(self.seen) < len(want):
            time.sleep(0.005)
        time.sleep(0.02)
        got, self.seen = self.seen, b""
        return got == want or got.hex()


def sheet(unit):
    """The keys as they lie on the device, printed for somebody to look at."""
    rows = [np.concatenate([unit.pictures[r * unit.columns + c] for c in range(unit.columns)], 1) for r in range(unit.rows)]
    out = io.BytesIO()
    Image.fromarray(np.concatenate(rows, 0).astype(np.uint8)).save(out, "PNG")
    text = base64.b64encode(out.getvalue()).decode()
    for at in range(0, len(text), 160):
        print("SHEET %s %s" % (unit.model, text[at:at + 160]), flush=True)


def dropped(since):
    """Reports to our devices that uhid itself lost since then, by the kernel's own log."""
    said = subprocess.run(["dmesg"], capture_output=True, text=True, check=True).stdout
    return sum(float(at) >= since for at in re.findall(r"^\[ *([0-9.]+)\].*:0FD9:.*Output queue is full", said, re.M))


def kernel_story(product, dice):
    """uhid cannot make a writer wait. An attempt in which it lost a report says nothing about the program, so it is
    made again, and says so. One without a loss is judged as it is."""
    for attempt in range(6):
        since, before, failed = time.clock_gettime(time.CLOCK_BOOTTIME), len(FAILED), None
        try:
            model_story(Kernel, product, dice)
        except (Failed, OSError, IndexError, subprocess.SubprocessError) as why:
            failed = why
        lost = dropped(since)
        if not lost:
            if failed:
                raise failed
            return
        print("  AGAIN uhid lost %d reports to the %s; what stands above for it does not count" % (lost, MODELS[product][0]), flush=True)
        del FAILED[before:]
    judge("%s: one attempt in six without a loss in uhid" % MODELS[product][0], False)


def model_story(way, product, dice):
    unit = way(product)
    link, tag = Link(unit), "%s (%s)" % (unit.model, "pipes" if way is Pipes else "hidraw")
    try:
        link.child.stdin.write(bytes([0xF0, 0x7D, 0x46, 0x4D, 2, 40, 0xF7]))
        kinds = [(0, "dark"), (1, "preview"), (3, "program"), (5, "lit")]
        for k in range(unit.keys):
            link.child.stdin.write(words(k + 1, "Camera %d" % (k + 1)) + bytes([0x90, k + 1, kinds[k % 4][0]]))
        good = lambda: len(unit.pictures) == unit.keys and all(unit.color(k) == kinds[k % 4][1] for k in range(unit.keys))
        try:
            wait("pictures", 15, good, 0.02)
        except Failed:
            pass
        judge("%s: each key shows the colour that was asked for, on its own place" % tag, good(), [unit.color(k) for k in range(unit.keys)])
        judge("%s: brightness" % tag, unit.bright == 40, unit.bright)
        time.sleep(0.3)
        ink = [unit.ink(k) for k in range(unit.keys)] if good() else []
        judge("%s: each key has words, and no two the same" % tag, ink and all(0.01 < i.mean() < 0.4 for i in ink) and len({i.tobytes() for i in ink}) == unit.keys)
        if ink and unit.model in SHEET:
            sheet(unit)
        # An L has its stem on the left and its foot below, whichever way a picture is turned or mirrored.
        drawn = unit.drawn
        link.child.stdin.write(words(1, "L"))
        try:
            wait("an L", 5, lambda: unit.drawn > drawn, 0.02)
        except Failed:
            pass
        i = unit.ink(0)
        up, across = np.flatnonzero(i.any(1)), np.flatnonzero(i.any(0))
        i = i[up[0]:up[-1] + 1, across[0]:across[-1] + 1].astype(float)
        h, w = i.shape
        judge("%s: the words stand upright and are not mirrored" % tag, h > w > 3 and i[:, :w // 2].any(1).all() and i[-2:].any(0).all() and not i[:h // 2, w // 2:].any(),
              "%dx%d %s" % (w, h, "/".join("".join(".#"[int(v)] for v in row) for row in i)))
        order = list(range(unit.keys))
        dice.shuffle(order)
        bad = []
        for k in order:
            for down in (True, False):
                unit.press(k, down)
                if (got := link.heard(bytes([0x90, k + 1, 127 if down else 0]))) is not True:
                    bad.append((k, down, got))
        judge("%s: %d keys, each its own note" % (tag, unit.keys), not bad, bad[:4])
        for d in range(unit.dials):
            unit.turn(d, 3)
            a = link.heard(bytes([0xB0, d + 1, 3]))
            unit.turn(d, -2)
            b = link.heard(bytes([0xB0, d + 1, 126]))
            unit.push(d, True)
            c = link.heard(bytes([0x90, 101 + d, 127]))
            unit.push(d, False)
            judge("%s: dial %d turns both ways and is a button" % (tag, d + 1), a is b is c is True, (a, b, c))
            time.sleep(0.05)
            link.seen = b""
        # Nonsense from the device: nothing is made of it, and the next good report counts.
        for _ in range(300):
            unit.play(bytes([dice.choice([0, 2, 4, 9, 255])]) + dice.randbytes(dice.randrange(0, 60)))
        time.sleep(0.3)
        quiet = link.seen
        unit.press(0, True)
        judge("%s: 300 reports of nonsense press nothing" % tag, quiet == b"" and link.heard(bytes([0x90, 1, 127])) is True and link.child.poll() is None, quiet[:20].hex())
        judge("%s: every report had the size and the numbers of the description" % tag, not unit.wrong, unit.wrong[:4])
        time.sleep(2.2)
        judge("%s: it says each second that it is alive" % tag, link.alive >= 2, link.alive)
        link.child.stdin.close()
        code = link.child.wait(5)
        time.sleep(0.1)
        judge("%s: at the end of the line the device is reset, and the program ends by itself" % tag, code == 0 and unit.log[-1] == "reset", (code, unit.log[-2:]))
    finally:
        link.child.kill()
        if isinstance(unit, Kernel):
            unit.unplug()


class Show(Studio):
    def shape(self, p):
        super().shape(p)
        row = next(r for r in p["inputs"] if r["id"]["value"] == 1)
        row["name"] = "Studio One"


def holders():
    out = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            with open("/proc/%s/cmdline" % pid, "rb") as f:
                if f.read().split(b"\0")[0] == HOLDER.encode():
                    out.append(int(pid))
        except OSError:
            pass
    return out


def daemon_story(held):
    show = Show("decks", [7, 8], rtc=None, extra=["--control-surface", WORK + "/surfaces.json"])
    held.append(show.stop)
    name = "Elgato Stream Deck XL"
    unit = Kernel(0x6C, name)
    held.append(lambda: unit.gone or unit.unplug())
    wait("the deck is listed", 10, lambda: name in show.cli("surface"), 0.3)
    judge("a deck that nobody bound is listed and left alone", not holders())
    show.cli("surface", "profile", "stream-deck", "keys", name, "operator")

    try:
        wait("tiles", 15, lambda: len(unit.pictures) >= 3 and "program" in {unit.color(k) for k in unit.pictures}, 0.05)
    except Failed:
        pass
    inputs = [int(r) for r in re.findall(r"^(\d+)", show.cli("mixer", "list"), re.M)]
    colors = {k: unit.color(k) for k in sorted(unit.pictures)}
    print("  info %s; mixer %s" % (colors, inputs), flush=True)
    judge("one key is red and one is green, as the show says", list(colors.values()).count("program") == 1 and list(colors.values()).count("preview") <= 1, colors)
    pid = holders()
    judge("one program holds it", len(pid) == 1, pid)
    with open("/proc/%d/environ" % pid[0], "rb") as f:
        env = f.read()
    judge("that program was told none of the daemon's secrets", b"TOKEN" not in env and not any(k.encode() in env for k in show.keys.values()))
    judge("the default brightness", unit.bright == 70, unit.bright)
    show.cli("surface", "brightness", "keys", 25)
    try:
        wait("bright", 10, lambda: unit.bright == 25, 0.02)
        wait("the file", 5, lambda: deep(json.load(open(WORK + "/surfaces.json")), "brightness") == 25, 0.05)
    except Failed:
        pass
    judge("another brightness, on the device and in the file", unit.bright == 25 and deep(json.load(open(WORK + "/surfaces.json")), "brightness") == 25, (unit.bright, open(WORK + "/surfaces.json").read()[:300]))

    # Shortcut 9 is the second one, so it lies on the second key.
    show.take(2)
    wait("another picture", 10, lambda: unit.color(0) != "program", 0.02)
    red = [k for k in unit.pictures if unit.color(k) == "program"]
    judge("the red key follows Program", len(red) == 1 and red != [0], red)

    def press_takes(what):
        if show.program() == 1:
            show.take(2)
            wait("another picture", 10, lambda: unit.color(0) != "program", 0.02)
        began = time.monotonic()
        unit.press(1, True)
        unit.press(1, False)
        try:
            wait("the key", 10, lambda: unit.color(0) == "program", 0.002)
        except Failed:
            pass
        took = time.monotonic() - began
        judge("%s: a key puts input 1 on Program, and its key turns red" % what, show.program() == 1 and unit.color(0) == "program", (show.program(), unit.color(0)))
        print("  info %.0f ms from the key to the red picture" % (1000 * took), flush=True)
    for turn in range(3):
        press_takes("press %d" % (turn + 1))
    before = unit.ink(0).copy()
    judge("a key has the input's name on it", before.mean() > 0.01, before.mean())

    # Pulled out and put back.
    unit.unplug()
    wait("the program ends", 10, lambda: not holders(), 0.05)
    judge("pulled out: the program ends and the show goes on", show.child.poll() is None and show.program() == 1)
    unit = Kernel(0x6C, name)
    wait("tiles again", 20, lambda: unit.color(0) == "program" and unit.bright == 25, 0.05)
    judge("put back: all pictures and the brightness are there again", True)
    press_takes("after the reconnect")

    # The program dies, or hangs.
    os.kill(holders()[0], signal.SIGKILL)
    began = time.monotonic()
    count = len(unit.log)
    wait("a new program", 20, lambda: len(unit.log) > count and unit.color(0) == "program", 0.02)
    judge("killed: another program took over", len(holders()) == 1, holders())
    print("  info %.1f s without it" % (time.monotonic() - began), flush=True)
    press_takes("after the kill")
    old = holders()[0]
    os.kill(old, signal.SIGSTOP)
    began = time.monotonic()
    asked = []
    while old in holders() and time.monotonic() - began < 40:
        at = time.monotonic()
        show.program()
        asked.append(time.monotonic() - at)
        time.sleep(0.2)
    judge("hung: the daemon ends it after ten seconds, and answers all the while", 8 < time.monotonic() - began < 20 and max(asked) < 3, "%.1f s, %.2f s" % (time.monotonic() - began, max(asked)))
    wait("a new program", 20, lambda: holders() and old not in holders(), 0.05)
    time.sleep(1)
    press_takes("after the hang")

    # The device itself takes nothing more.
    unit.pump.send_signal(signal.SIGSTOP)
    old = holders()[0]
    show.take(2)
    at = time.monotonic()
    judge("a device that takes nothing: the show still switches", show.program() == 2 and time.monotonic() - at < 3)
    time.sleep(7)
    unit.pump.send_signal(signal.SIGCONT)
    try:
        wait("it is back", 30, lambda: unit.color(0) in ("dark", "preview"), 0.05)
    except Failed:
        pass
    judge("and it is drawn right when the device takes reports again", unit.color(0) in ("dark", "preview") and not unit.wrong, (unit.color(0), unit.wrong[:3]))
    press_takes("after the stuck device")
    held.remove(show.stop)
    show.stop()
    judge("the daemon's end resets the device and leaves no program", unit.log[-1] == "reset" and not holders(), (unit.log[-3:], holders()))
    judge("no report was wrong in all of this", not unit.wrong, unit.wrong[:4])


faulthandler.dump_traceback_later(540, exit=True)


subprocess.run(["cc", "-O2", "-pthread", "-x", "c", "-", "-o", WORK + "/pump"], input=PUMP, text=True, check=True)
dice, held = random.Random(int(sys.argv[1])), []
try:
    # The Original's reports are longer than uhid allows. The Mini sends 120 at once, so it is also played where none is lost.
    for product in (0x60, 0x63):
        model_story(Pipes, product, dice)
    for product in (0x80, 0x63, 0x6C, 0x84):
        kernel_story(product, dice)
    began = time.clock_gettime(time.CLOCK_BOOTTIME)
    daemon_story(held)
    judge("uhid lost nothing of the daemon's story", dropped(began) == 0, dropped(began))
except (Failed, OSError, IndexError, subprocess.SubprocessError) as why:
    import traceback
    traceback.print_exc(file=sys.stdout)
    judge("the story ended early", False, why)
finally:
    for end in reversed(held):
        try:
            end()
        except Exception as why:
            print("  NOTE", why)
sys.stdout.flush()
os._exit(1 if FAILED else 0)
