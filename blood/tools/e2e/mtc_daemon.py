"""The cases of mtc_daemon.sh: once at 25 frames a second, once at 29.97 with drop-frame.

A pseudo-terminal in raw mode stands in for /dev/snd/midiC1D0. It is not a MIDI device, and nothing here has met ALSA.
The chain of proof: the sender's own clock says which label is due when; the daemon's MIDI output is stamped with that
clock as it arrives; the daemon's LTC output, which has the same count, is in the recording beside the pictures."""
import json, os, random, signal, subprocess, sys, threading, time, tty
from program_film import whole_film

sys.path[:0] = ["tools/e2e", os.environ["MTC_TOOLS"]]
import mido, mtc_reference
import schedule_restart as show
from ltc_daemon import Daemon, Rate, build, label_time, read_ltc
from schedule_media import read_pictures
from schedule_restart import check, note

WORK = os.environ["FM_WORK"]
NODE, CARD = "/dev/snd/midiC1D0", WORK + "/asound/card1"


class Label:
    """What timecode_tools asks of a timecode. Its own counting is not used: it is not exact at 29.97."""

    def __init__(self, rate, number):
        self.framerate = {24: "24", 25: "25", 30: "29.97" if rate.drop else "30"}[rate.count]
        if rate.drop:
            tens, rest = divmod(number, 17982)
            number += 18 * tens + (2 * ((rest - 2) // 1798) if rest > 1 else 0)
        self.frames = number

        def split(n):
            f, s = n % rate.count, n // rate.count
            return s // 3600 % 24, s // 60 % 60, s % 60, f
        self.frames_to_tc = split

    def text(self):
        return "%02d:%02d:%02d:%02d" % self.frames_to_tc(self.frames)


mtc_reference.mtc_decode = lambda four: bytes(four)  # the four bytes, before its own counting


class Desk:
    """A plugged-in device that sends timecode from `number` at `begin` on, and stamps what it hears."""

    def __init__(self, rate, number, begin):
        self.rate, self.number, self.begin = rate, number, begin
        self.heard, self.sending, self.open, self.skipped, self.noise = [], True, True, 0, 0
        self.master, self.slave = os.openpty()
        tty.setraw(self.slave)
        os.makedirs(CARD, exist_ok=True)
        os.symlink(os.ttyname(self.slave), NODE)
        with open(CARD + "/midi0", "w") as f:
            f.write("Desk\n\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\n")
        threading.Thread(target=self.listen, daemon=True).start()
        self.sender = threading.Thread(target=self.send, daemon=True)
        self.sender.start()

    def truth(self, at):
        return self.number + (at - self.begin) * self.rate.fps

    def listen(self):
        while self.open:
            try:
                part = os.read(self.master, 4096)
            except OSError:
                return
            self.heard.append((time.monotonic(), part))

    def send(self):
        dice, q = random.Random(7), max(0, int((time.monotonic() - self.begin) * 4 * self.rate.fps) // 8 * 8)
        while self.sending:
            at = self.begin + q / 4 / self.rate.fps
            wait = at - time.monotonic()
            if wait > 0:
                time.sleep(wait)
            piece = bytes(mtc_reference.mtc_quarter_frame(Label(self.rate, self.number + q // 8 * 2), q % 8))
            chance = dice.random()
            if chance < 0.02 and q > 200:
                self.skipped += 1  # lost on the way
            else:
                os.write(self.master, piece)
            if chance > 0.98:  # other makers' data, a cut full-frame message, a full-frame one that is not whole
                self.noise += 1
                os.write(self.master, dice.choice([b"\xf0\x43" + bytes(400) + b"\xf7", b"\xf0\x7f\x7f\x01\x01\x21\x02", b"\xf0\x7f\x7f\x01\x01\x3f\x7f\x7f\x7f\xf7", b"\xf8\xfe"]))
            q += 1

    def stop(self):
        self.sending = False
        self.sender.join()

    def unplug(self):
        self.stop()
        self.open = False
        os.remove(CARD + "/midi0")
        os.remove(NODE)
        os.close(self.slave)
        os.close(self.master)

    def labels(self):
        """(time of its last piece, frame number, whether by a full-frame message) for every label heard."""
        parser, pieces, out, odd = mido.Parser(), {}, [], 0
        for at, part in self.heard:
            parser.feed(part)
            for m in parser:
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
                if four[0] >> 5 != {24: 0, 25: 1, 30: 2 if self.rate.drop else 3}[self.rate.count]:
                    odd += 1
                out.append((at, self.rate.number("%d:%d:%d:%d" % (four[0] & 31, four[1], four[2], four[3])), whole))
        return out, odd


def case(rate, name):
    note("--- " + name)
    base = int(time.time() + 3 * 3600 + 17 * 60) // 60 * 60
    if base % 86400 > 86000:
        base += 1200
    text = time.strftime("%H:%M:%S", time.gmtime(base))
    bundle, clips = build(rate, text + ":00")
    d = Daemon(bundle, "--timecode-midi", "Desk", "--record-track", "LTC out=aux:A", "--record-track-codec", "pcm")
    d.must("MIDI is selected, in and out, before the device is there", "clock", "timecode", "midi=both", "zone=UTC", "hold=1000", "out=a:left:-12")
    got = d.until("NoChannel", 3)
    check("without the device the status says so, with an alarm", got.get("state") == "NoChannel" and got.get("alarm"), got)
    number = rate.number(text + (":02" if rate.drop else ":00"))
    desk = Desk(rate, number, time.monotonic() + 0.2)
    got = d.until("Locked", 6)
    check("the device is found and its timecode is read", got.get("state") == "Locked" and not got.get("alarm") and got.get("rate") == rate.count, got)
    apart = []
    for _ in range(20):
        before = time.monotonic()
        wall, got = time.time(), d.timecode()
        after = time.monotonic()
        # The time of day of a label is that of its number at the label's own rate.
        middle = (before + after) / 2
        label = desk.truth(middle)
        read = rate.number(got["text"]) if got.get("text") else -1e9
        apart.append((read - label, (after - before) * rate.fps / 2))
    note("the status against the sender's own clock: %.2f to %.2f frames, asked with an uncertainty of up to %.2f" % (min(a for a, _ in apart), max(a for a, _ in apart), max(s for _, s in apart)))
    check("the status names the sender's label, within two frames", all(abs(a) <= 2 + s for a, s in apart))
    r = d.cli("clock", "list", token=show.VIEWER)
    note("the console says: " + next((x for x in r.stdout.splitlines() if "timecode" in x), r.stdout[:200]))
    word = lambda n, c: "%d:%d:60:cut:media" % (n, 100 + c.number)
    d.must("a list of two clips", "playlist", "set", "off", word(1, clips[0]), word(2, clips[1]))
    now = desk.truth(time.monotonic()) / (rate.fps if rate.drop else rate.count)
    first, again = int(now) + 8, int(now) + 24  # the second one is about six seconds after the unplugging
    midnight = base - base % 86400
    d.must("two starts by the time of day of the timecode", "playlist", "times", "set", show.start_word(1, midnight + first, "UTC", "entry=1"), show.start_word(2, midnight + again, "UTC", "entry=2"))
    d.must("recording begins", "record", "start", "1")
    time.sleep(16)
    got = d.timecode()
    check("%d lost and %d foreign messages later it is still locked and never jumped" % (desk.skipped, desk.noise), got.get("state") == "Locked" and got.get("jumps") == 0 and desk.skipped > 5 and desk.noise > 5, got)
    desk.unplug()
    pulled = time.monotonic()
    got = d.until("Holding", 1)
    check("a pulled cable is bridged first, with an alarm", got.get("state") == "Holding" and got.get("alarm"), got)
    got = d.until("NoChannel", 3)
    check("then the status says that the device is gone", got.get("state") == "NoChannel" and got.get("alarm"), got)
    time.sleep(max(0.0, pulled + 12 - time.monotonic()))
    second = Desk(rate, desk.number, desk.begin)
    # The same clock went on; its messages begin with the present label.
    got = d.until("Locked", 8)
    check("it follows again when the device is back", got.get("state") == "Locked" and got.get("jumps") == 0, got)
    time.sleep(2)
    d.cli("record", "stop", "1")
    time.sleep(3)
    second.stop()
    d.p.send_signal(signal.SIGTERM)
    d.p.wait(30)

    labels, odd = desk.labels()
    steady = [x for x in labels if x[0] > desk.begin + 6 and not x[2]]
    late = sorted(n + 1.75 - desk.truth(at) for at, n, _ in steady)
    check("mido and timecode_tools read every message that the daemon sends", len(steady) > 100 and odd == 0, "%d labels, %d odd messages" % (len(steady), odd))
    if not steady:
        return
    note("what it sends against the sender's own clock: %.2f to %.2f frames, median %.2f" % (late[0], late[-1], late[len(late) // 2]))
    check("it sends the time that came in, within a frame and a half", max(abs(late[0]), abs(late[-1])) <= 1.5)
    steps = [b[1] - a[1] for a, b in zip(steady, steady[1:])]
    check("its labels follow each other two frames apart", all(s == 2 for s in steps), sorted(set(steps)))
    check("a full-frame message says where it begins", any(x[2] for x in labels))
    sent = read_ltc(whole_film(d.record), 1, 0, rate)
    check("the show's time is in the recording", len(sent) > 30 * rate.count, len(sent))
    if not sent:
        return
    probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format_tags:stream_tags", "-of", "json", d.record], capture_output=True, text=True).stdout)
    tags = [probe.get("format", {}).get("tags", {})] + [s.get("tags", {}) for s in probe["streams"]]
    stamp = next((v for t in tags for k, v in t.items() if k.lower() == "timecode"), None)
    heard = label_time(sent, 0.0, rate.fps)
    check("the recording's own timecode is the show's, within a frame", stamp is not None and abs(rate.number(stamp) - heard) <= 1, "%s on the file, %.2f frames off" % (stamp, rate.number(stamp) - heard if stamp else 0))
    pictures = read_pictures(d.record)
    for n, (when, clip) in enumerate([(first, clips[0]), (again, clips[1])]):
        seen = [i for i, p in enumerate(pictures) if p is not None and p[0] == clip.number and (n == 0 or (p[1] <= 1 and i / rate.fps > again - first - 3))]
        due = rate.number(time.strftime("%H:%M:%S:", time.gmtime(when)) + ("02" if rate.drop and when % 60 == 0 and when // 60 % 10 else "00"))
        off = label_time(sent, seen[0] / rate.fps, rate.fps) - due if seen else 999
        what = "a timed start is on the frame that the timecode names" if n == 0 else "so is one while the device is unplugged"
        check(what + ", within a frame", seen and abs(off) <= 1.05 and pictures[seen[0]][1] <= 1, "%.2f frames off, first picture %s" % (off, pictures[seen[0]] if seen else None))
    jumps = [(a, b) for a, b in zip(sent, sent[1:]) if b[0] - a[0] != 1]
    # The machine's clock takes over while it is unplugged; coming back may correct it by a frame.
    check("the show's time never jumps, through the loss and the return", all(abs(b[0] - a[0] - 1) <= 1 for a, b in jumps) and len(jumps) <= 1, jumps[:3])
    second.open = False
    os.remove(CARD + "/midi0")
    os.remove(NODE)


try:
    for rate, name in [(Rate(25, 1, 25, False, 48000, "25/1"), "25 frames a second"), (Rate(30000, 1001, 30, True, 48000, "30000/1001df"), "29.97 frames a second, drop-frame")]:
        case(rate, name)
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS mtc_daemon")
sys.exit(bool(show.FAILED))
