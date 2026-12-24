"""Runs inside the emulated machine of mtc_kernel.sh, on a kernel with real ALSA MIDI ports.

mido sends timecode to the sequencer's side of a snd-virmidi port and reads what the daemon answers there; the daemon
has the port's raw device. Everything is emulated and slow, so messages come late by more than on a real machine: the
limits are in frames and generous, but no label may be skipped or doubled and the time may not jump. The machine's own
clock can run slower than ours; everything here is measured by it."""
import faulthandler, glob, json, os, secrets, shutil, subprocess, sys, threading, time

sys.path.insert(0, os.environ["MTC_TOOLS"])
import mido, mtc_reference

BIN, SHOWS = os.environ["FM_BIN"], os.environ["SHOWS"]
RUNS = int(os.environ.get("RUNS", "3"))
DRIVER = "/sys/bus/platform/drivers/snd_virmidi/"
TOKENS = {"FREEMIX_%s_TOKEN" % n: secrets.token_hex(32) for n in ("OPERATOR", "VIEWER", "ADMIN")}
FAILED = []


def check(what, ok, more=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", what, " | %s" % (more,) if more != "" else ""), flush=True)
    if not ok:
        FAILED.append(what)


def label_of(number, count, drop):
    if drop:
        tens, rest = divmod(number, 17982)
        number += 18 * tens + (2 * ((rest - 2) // 1798) if rest > 1 else 0)
    f, s = number % count, number // count
    return s // 3600 % 24, s // 60 % 60, s % 60, f


def number_of(h, m, s, f, count, drop):
    minutes = h * 60 + m
    return (minutes * 60 + s) * count + f - (2 * (minutes - minutes // 10) if drop else 0)


class Label:
    """What timecode_tools asks of a timecode."""

    def __init__(self, number, count, drop):
        self.framerate, self.frames = {25: "25", 30: "29.97" if drop else "30"}[count], number
        self.frames_to_tc = lambda n: label_of(n, count, drop)


mtc_reference.mtc_decode = lambda four: bytes(four)


def port_name(names):
    return next((n for n in names if "VirMIDI" in n or "Virtual Raw MIDI" in n), None)


class Desk:
    def __init__(self, number, count, fps, drop):
        self.number, self.count, self.fps, self.drop = number, count, fps, drop
        self.begin, self.heard, self.sending, self.latest = time.monotonic() + 0.5, [], True, 0.0
        self.input = mido.open_input(port_name(mido.get_input_names()), callback=lambda m: self.heard.append((time.monotonic(), m)))
        self.input._rt.ignore_types(False, False, False)
        self.output = mido.open_output(port_name(mido.get_output_names()))
        self.sender = threading.Thread(target=self.send, daemon=True)
        self.sender.start()

    def truth(self, at):
        return self.number + (at - self.begin) * self.fps

    def send(self):
        q = 0
        while self.sending:
            wait = self.begin + q / 4 / self.fps - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            self.latest = max(self.latest, -wait)
            piece = mtc_reference.mtc_quarter_frame(Label(self.number + q // 8 * 2, self.count, self.drop), q % 8)
            self.output.send(mido.Message.from_bytes(bytes(piece)))
            q += 1

    def stop(self):
        self.sending = False
        self.sender.join()
        self.output.close()

    def close(self):
        """Only when nothing comes in any more: RtMidi's close waits for its thread, which waits for Python."""
        time.sleep(0.5)
        self.input.close()

    def labels(self):
        pieces, out, odd = {}, [], 0
        for at, m in list(self.heard):
            if m.type == "quarter_frame":
                if m.frame_type == 0:
                    pieces = {}
                pieces[m.frame_type] = m.frame_value
                if m.frame_type != 7 or len(pieces) < 8:
                    continue
                four, whole = mtc_reference.mtc_decode_quarter_frames([(k << 4) | pieces[k] for k in range(8)]), False
            elif m.type == "sysex" and len(m.data) == 8 and tuple(m.data[:1] + m.data[2:4]) == (0x7F, 1, 1):
                four, whole = bytes(m.data[4:]), True
            else:
                odd += 1
                continue
            odd += four[0] >> 5 != {25: 1, 30: 2 if self.drop else 3}[self.count]
            out.append((at, number_of(four[0] & 31, four[1], four[2], four[3], self.count, self.drop), whole))
        return out, odd


class Daemon:
    def __init__(self, bundle, device):
        self.log = bundle + ".log"
        env = dict(os.environ, **TOKENS)
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", "18080", "--control-listen", "127.0.0.1:19080", "--timecode-midi", device],
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        end = time.monotonic() + 180
        while self.cli("clock", "list").returncode:
            if self.p.poll() is not None or time.monotonic() > end:
                print(open(self.log).read()[-2000:])
                check("the daemon starts", False)
                raise SystemExit(1)
            time.sleep(0.5)

    def cli(self, *words):
        return subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:19080", *words], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKENS["FREEMIX_ADMIN_TOKEN"]), timeout=120)

    def timecode(self):
        r = self.cli("clock", "list", "--json")
        return (json.loads(r.stdout).get("timecode") or {}) if r.returncode == 0 else {"why": r.stderr[-200:]}

    def until(self, state, seconds):
        end = time.monotonic() + seconds
        got = self.timecode()
        while got.get("state") != state and time.monotonic() < end:
            time.sleep(0.2)
            got = self.timecode()
        return got


def plug(there):
    with open(DRIVER + ("bind" if there else "unbind"), "w") as f:
        f.write("snd_virmidi.0")


def holders():
    """Who has the raw port open."""
    out = []
    for link in glob.glob("/proc/[0-9]*/fd/*"):
        try:
            if "/snd/" in os.readlink(link):
                out.append(link + " " + os.readlink(link))
        except OSError:
            pass
    return out


def case(run, count, fps, drop):
    # A case takes about a minute here. One that hangs says where.
    faulthandler.dump_traceback_later(200, repeat=False, file=sys.stdout)
    print("--- run %d at %.2f frames a second%s" % (run, fps, ", drop-frame" if drop else ""), flush=True)
    bundle = "/tmp/run%d-%d.freemix" % (run, count)
    shutil.copytree("%s/show%d.freemix" % (SHOWS, count), bundle)
    device = open("/proc/asound/card0/midi0").readline().strip()
    d = Daemon(bundle, device)
    try:
        r = d.cli("clock", "timecode", "midi=both", "zone=UTC", "hold=1000")
        check("the port %r is selected, in and out" % device, r.returncode == 0, r.stderr.strip()[:200])
        with open("/proc/asound/card0/midi0") as f:
            check("the kernel says that the daemon has the port open", "Owner PID    : %d" % d.p.pid in f.read())
        desk = Desk(number_of(10, 59, 50, 0, count, drop), count, fps, drop)
        got = d.until("Locked", 20)
        check("mido's timecode is read through the kernel's port", got.get("state") == "Locked" and got.get("rate") == count, got)
        time.sleep(3)
        first, apart = time.monotonic(), []
        while time.monotonic() - first < 9:
            before = time.monotonic()
            got = d.timecode()
            after = time.monotonic()
            if got.get("text"):
                h, m, s, f = (int(x) for x in got["text"].replace(";", ":").replace(".", ":").split(":"))
                n = number_of(h, m, s, f, count, drop)
                # Somewhere between the question and the answer it was this label.
                apart.append(max(desk.truth(before) - n, n - desk.truth(after), 0.0))
        check("over nine seconds it stays locked and never jumps", got.get("state") == "Locked" and got.get("jumps") == 0, got)
        check("each status names a label that mido sent between question and answer, within three frames", apart and max(apart) <= 3, "%d answers, at most %.2f frames outside; mido itself sent up to %.0f ms late" % (len(apart), max(apart, default=-1), desk.latest * 1000))
        labels, odd = desk.labels()
        steady = [x for x in labels if x[0] > first and not x[2]]
        off = sorted(n + 1.75 - desk.truth(at) for at, n, _ in steady)
        check("mido reads the daemon's own timecode from the port, without an odd message", len(steady) > 80 and odd == 0, "%d labels, %d odd" % (len(steady), odd))
        if steady:
            steps = sorted({b[1] - a[1] for a, b in zip(steady, steady[1:])})
            check("its labels follow each other two frames apart", steps == [2], steps)
            middle = off[len(off) // 2]
            check("and say the time that came in, within three frames in the middle", abs(middle) <= 3, "%.2f to %.2f frames, median %.2f" % (off[0], off[-1], middle))
        desk.stop()
        gone = threading.Thread(target=plug, args=(False,), daemon=True)
        gone.start()
        got = d.until("NoChannel", 30)
        gone.join(30)
        if gone.is_alive():
            print("  still open: %s" % holders(), flush=True)
        check("the driver takes the port away while it is open: the daemon lets go and says so", not gone.is_alive() and got.get("state") == "NoChannel" and got.get("alarm"), got)
        desk.close()
        plug(True)
        time.sleep(1)
        again = Desk(desk.truth(time.monotonic() + 0.5).__int__() // 2 * 2, count, fps, drop)
        got = d.until("Locked", 30)
        check("when it is back the daemon opens it again and follows", got.get("state") == "Locked", got)
        again.stop()
        check("the daemon still runs", d.p.poll() is None)
    finally:
        d.p.terminate()
        try:
            d.p.wait(60)
        except subprocess.TimeoutExpired:
            d.p.kill()
            d.p.wait()
    again.close()


try:
    for m in ("snd-seq", "snd-seq-midi", "snd-virmidi"):
        r = subprocess.run(["modprobe", "-d", os.environ["KERNEL_DIR"], "-S", os.environ["KERNEL_VERSION"], m] + (["midi_devs=1"] if m == "snd-virmidi" else []), capture_output=True, text=True)
        if r.returncode:
            print("  modprobe %s: %s" % (m, r.stderr.strip()))
    time.sleep(1)
    print("  /dev/snd: %s; sequencer ports: %s" % (" ".join(sorted(os.listdir("/dev/snd"))), mido.get_output_names()), flush=True)
    for run in range(1, RUNS + 1):
        case(run, 25, 25.0, False)
        case(run, 30, 30000 / 1001, True)
except BaseException as e:
    import traceback
    traceback.print_exc()
    FAILED.append(repr(e))
print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "PASS mtc_kernel", flush=True)
