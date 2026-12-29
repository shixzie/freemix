"""The lamps of `freemix-desktop gpio` on a running show, with the kernel's gpio-sim. See gpio_daemon.sh."""
import json
import os
import random
import signal
import socket
import struct
import subprocess
import sys
import time
import urllib.request

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
AS_ROOT = os.environ["AS_ROOT"].split()
CONFIG = "/sys/kernel/config/gpio-sim/fm-%d" % os.getpid()
LABEL = "fm-lamps"
LIGHT_MS, AGAIN_MS = 100, 2000
# Line of the chip, and what it shows. Not in order, and not from zero on.
LAMPS = {5: "on-air.1", 2: "on-air.2", 7: "preview.1", 3: "preview.2", 6: "overlay.3"}
CUTS = 20


class Failed(Exception):
    pass


def check(ok, what, *seen):
    if not ok:
        raise Failed(" ".join([what] + [repr(s)[:600] for s in seen]))


def as_root(script, *args):
    done = subprocess.run(AS_ROOT + ["sh", "-eu", "-c", script, "sh", *args], capture_output=True, text=True, timeout=20)
    check(done.returncode == 0, "as root: " + script, done.stderr)
    return done.stdout.split()


class Chip:
    def __init__(self):
        self.number, self.values = None, {}

    def make(self):
        as_root('mkdir "$1" "$1/bank"; echo 8 >"$1/bank/num_lines"; echo "$2" >"$1/bank/label"', CONFIG, LABEL)

    def plug(self):
        """The node belongs to the user of this script, as a udev rule would do it for an operator."""
        chip, device = as_root('echo 1 >"$1/live"; chip=$(cat "$1/bank/chip_name")\n'
                               'if command -v udevadm >/dev/null; then udevadm settle -t 5 || true; fi\n'
                               'chown "$2" "/dev/$chip"; echo "$chip" "$(cat "$1/dev_name")"', CONFIG, str(os.getuid()))
        place = "/sys/devices/platform/%s/%s/sim_gpio%%d/value" % (device, chip)
        self.values = {line: os.open(place % line, os.O_RDONLY) for line in range(8)}
        number = int(chip.removeprefix("gpiochip"))
        same = self.number in (None, number)
        self.number = number
        return same

    def pull(self):
        for fd in self.values.values():
            os.close(fd)
        self.values = {}
        as_root('echo 0 >"$1/live"', CONFIG)

    def lit(self):
        return {line for line, fd in self.values.items() if os.pread(fd, 8, 0).strip() == b"1"}

    def away(self):
        if self.values:
            self.pull()
        # The kernel refuses a 0 where a 0 is.
        as_root('[ -d "$1" ] || exit 0; [ "$(cat "$1/live")" = 0 ] || echo 0 >"$1/live"; [ ! -d "$1/bank" ] || rmdir "$1/bank"; rmdir "$1"', CONFIG)


class Program:
    """A process that ends with this script, and what it said."""
    all = []

    def __init__(self, name, *args, env=None):
        self.log = "%s/%s-%d.log" % (WORK, name, len(Program.all))
        with open(self.log, "w") as log:
            self.p = subprocess.Popen([BIN + "/" + name, *args], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
        Program.all.append(self)

    def text(self):
        with open(self.log, errors="replace") as f:
            return f.read()

    def says(self, words, seconds, times=1):
        until = time.monotonic() + seconds
        while self.text().count(words) < times:
            check(self.p.poll() is None and time.monotonic() < until, "it does not say %r" % words, self.text()[-600:])
            time.sleep(0.01)

    def end(self, how=signal.SIGTERM):
        self.p.send_signal(how)
        code = self.p.wait(40)
        if how == signal.SIGTERM:
            check(code == 0, "it ends with 0", code, self.text()[-1500:])


def free_port(kind):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Show:
    def __init__(self, lamps_port):
        self.surface = WORK + "/station/surface.json"
        os.makedirs(WORK + "/station", mode=0o700)
        os.makedirs(WORK + "/home", mode=0o700)
        with open(self.surface, "w") as f:
            json.dump({"version": 1, "devices": [{"id": "pins", "osc": "127.0.0.1:%d" % lamps_port, "refresh_ms": 500}],
                       "lamps": [{"device": "pins", "output": "/gpio/%d" % n, "shows": what} for n, what in LAMPS.items()]}, f)
        self.vmix = free_port(socket.SOCK_STREAM)

    def start(self):
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=os.environ["OPERATOR"], FREEMIX_VIEWER_TOKEN=os.environ["VIEWER"],
                   FREEMIX_ADMIN_TOKEN=os.environ["ADMIN"])
        self.daemon = Program("freemixd", "serve", WORK + "/show.freemix", "--sim", "--port", os.environ["HTTP_PORT"], "--control-listen", os.environ["CONTROL"],
                              "--vmix-listen", "127.0.0.1:%d" % self.vmix, "--control-surface", self.surface, env=env)
        until = time.monotonic() + 60
        while self.status() is None:
            check(self.daemon.p.poll() is None and time.monotonic() < until, "the daemon starts", self.daemon.text()[-2000:])
            time.sleep(0.01)
        self.line = socket.create_connection(("127.0.0.1", self.vmix), 10)
        self.line.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.replies = self.line.makefile("rb")
        check(self.replies.readline().startswith(b"VERSION OK"), "the vMix port greets")

    def status(self):
        ask = urllib.request.Request("http://127.0.0.1:%s/api/status" % os.environ["HTTP_PORT"], headers={"Authorization": "Bearer " + os.environ["VIEWER"]})
        try:
            with urllib.request.urlopen(ask, timeout=5) as reply:
                return json.load(reply)
        except OSError:
            return None

    def do(self, function):
        """One command. The time is that of the last moment before it was sent."""
        sent = time.monotonic()
        self.line.sendall(b"FUNCTION " + function.encode() + b"\r\n")
        return sent

    def done(self, function):
        got = self.replies.readline()
        check(got == b"FUNCTION OK Completed\r\n", "the daemon carries out " + function, got)


def lamps(program, preview, overlay=False):
    """The lines that must be lit."""
    wanted = {"on-air.%d" % program, "preview.%d" % preview} | ({"overlay.3"} if overlay else set())
    return {line for line, what in LAMPS.items() if what in wanted}


def right(chip, wanted, since, limit_ms, what):
    """How many ms after `since` exactly these lines were lit."""
    while True:
        lit, now = chip.lit(), time.monotonic()
        if lit == wanted:
            took = (now - since) * 1000
            check(took <= limit_ms, "%s: the lamps were right after %.1f ms, %d allowed" % (what, took, limit_ms))
            return took
        check((now - since) * 1000 <= limit_ms + 3000, "%s: the lamps stay wrong" % what, lit, wanted)
        time.sleep(0.0005)


def stays(chip, wanted, seconds, what):
    until = time.monotonic() + seconds
    while time.monotonic() < until:
        lit = chip.lit()
        check(lit == wanted, what, lit, wanted)
        time.sleep(0.002)


def helper(port, chip, label=LABEL):
    return Program("freemix-desktop", "gpio", str(port), str(chip.number), label, *map(str, LAMPS))


def run(chip):
    dice = random.Random(6)
    port = free_port(socket.SOCK_DGRAM)
    show = Show(port)
    show.start()
    for function in ("PreviewInput Input=1", "Cut", "PreviewInput Input=2"):
        show.do(function)
        show.done(function)
    now = show.status()
    check((now["desired_program"], now["desired_preview"]) == (1, 2), "input 1 is on Program and 2 on Preview", now["desired_program"], now["desired_preview"])
    program, preview = 1, 2

    chip.plug()
    wrong = helper(port, chip, "fm-lamp")
    wrong.says("gpio lamps unavailable", 5)
    stays(chip, set(), 1.2, "a wrong label leaves every lamp dark")
    wrong.end()
    print("PASS a chip with another label is not touched")

    began = time.monotonic()
    pins = helper(port, chip)
    took = right(chip, lamps(program, preview), began, AGAIN_MS, "a helper that starts during the show")
    print("PASS a helper that starts during the show has the lamps right after %.0f ms" % took)

    times = []
    for n in range(CUTS):
        time.sleep(dice.uniform(0.1, 0.7))
        sent = show.do("Cut")
        program, preview = preview, program
        times.append(right(chip, lamps(program, preview), sent, LIGHT_MS, "cut %d" % (n + 1)))
        show.done("Cut")
    times.sort()
    print("PASS %d cuts: every lamp right after %.1f ms at the median and %.1f ms at worst, from the command to the pin" % (CUTS, times[CUTS // 2], times[-1]))
    for function, on in (("OverlayInput1In Input=3", True), ("OverlayInput1Off", False)):
        sent = show.do(function)
        if not on:
            took = right(chip, lamps(program, preview), sent, LIGHT_MS, function)
        else:
            took = right(chip, lamps(program, preview, True), sent, LIGHT_MS, function)
        show.done(function)
        print("PASS %s: right after %.1f ms" % (function.split()[0], took))

    other_port = free_port(socket.SOCK_DGRAM)
    other = helper(other_port, chip)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
        for _ in range(20):
            for line in LAMPS:
                address = b"/gpio/%d" % line
                s.sendto(address + b"\0" * (4 - len(address) % 4) + b",f\0\0" + struct.pack(">f", 1), ("127.0.0.1", other_port))
            stays(chip, lamps(program, preview), 0.05, "a second helper changes no lamp of a bank that is held")
    other.says("gpio lamps unavailable", 2)
    other.end()
    print("PASS a bank that is held is not touched by a second helper")

    waits = []
    for n in range(3):
        chip.pull()
        # Until then it holds the old chip, and the kernel would give the new one another number.
        pins.says("gpio lamps unavailable", 3, n + 1)
        show.do("Cut")
        show.done("Cut")
        program, preview = preview, program
        check(chip.plug(), "the kernel gives the chip its number again, as the helper needs it", chip.number)
        waits.append(right(chip, lamps(program, preview), time.monotonic(), AGAIN_MS, "after the chip was away"))
        pins.says("gpio lamps reconnected", 1, n + 1)
    print("PASS the chip was away 3 times and the show was cut meanwhile: right again after %s ms" % ", ".join("%.0f" % w for w in waits))

    killed = time.monotonic()
    show.daemon.end(signal.SIGKILL)
    took = right(chip, set(), killed, AGAIN_MS, "after the daemon was killed")
    print("PASS the daemon was killed: every lamp dark after %.0f ms" % took)
    show.start()
    now = show.status()
    program, preview = now["desired_program"], now["desired_preview"]
    took = right(chip, lamps(program, preview), time.monotonic(), AGAIN_MS, "after the daemon came back")
    print("PASS the daemon came back: right again after %.0f ms" % took)
    show.daemon.end()
    took = right(chip, set(), time.monotonic(), LIGHT_MS, "after the daemon ended")
    print("PASS the daemon ended: every lamp dark %.0f ms later" % took)
    pins.end()
    check(chip.lit() == set(), "a helper that ends leaves the lamps dark", chip.lit())


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    chip = Chip()
    try:
        chip.make()
        run(chip)
        print("PASS gpio_daemon")
    except Failed as fault:
        print("FAIL", fault)
        for one in Program.all:
            print("--- %s\n%s" % (one.log, one.text()[-1500:]))
        sys.exit(1)
    finally:
        for one in Program.all:
            if one.p.poll() is None:
                one.p.kill()
                one.p.wait()
        chip.away()


main()
