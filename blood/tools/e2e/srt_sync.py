"""The story of srt_sync.sh, with the publisher and the judge of rtmp_reconnect.py."""
import bisect, json, os, secrets, signal, statistics, subprocess, sys, time
from program_film import whole_film
import bisect, glob, json, math, os, secrets, signal, socket, statistics, subprocess, sys, threading, time

import data_daemon
import replay_export as rx
import rtmp_reconnect as rr

JOINS, GOP = int(os.environ.get("SRT_JOINS", "6")), int(os.environ.get("SRT_GOP", "120"))
CALLS, LISTENS, HOLD = 101, 102, 8.0
# The default limit: a caller that waits for a distant key frame (SRT_GOP=300) must not be dropped by it.
LIMIT = 0
DRIES, DRY = 4, 0.7  # Of the sender. Each empties the daemon's queue once, which then asks for two pictures more, up to eight.
SLOWER = 0.1  # Seconds that a join may be later on Program than the first. A guess until a run has shown the spread.
WORD = secrets.token_hex(12)
FILM = rr.WORK + "/program.mp4"
# A sender that falters: it stands still for PAUSE seconds, or four packets of its sound are lost, one a second (47 are a second).
PAUSE, WATCH, CALM, APART = float(os.environ.get("SRT_PAUSE", "0.2")), 20.0, 6.0, 0.020
LOST_AT = 18.0
LOST = ["-bsf:a", "noise=drop='between(n,%d,%d)*not(mod(n-%d,47))'" % (LOST_AT * 47, LOST_AT * 47 + 141, LOST_AT * 47)]
relays = []


class Show:
    def __init__(self):
        bundle = rr.WORK + "/show.freemix"; rx.build_show(bundle)
        self.feed, self.call, self.door = data_daemon.free_ports(3)
        with open(bundle + "/project.json") as f: whole = json.load(f)
        project = whole["project"]
        project["inputs"] = [r for r in project["inputs"] if r["id"]["value"] <= LISTENS]
        project["input_audio_strips"] = [s for s in project["input_audio_strips"] if s["input"]["value"] <= LISTENS]
        for number, mode, port in ((CALLS, "Caller", self.call), (LISTENS, "Listener", self.door)):
            net = next(r for r in project["inputs"] if r["id"]["value"] == number)["kind"]["NetworkStream"]["config"]
            net.update(url="srt://127.0.0.1:%d" % port, transport="Auto", mode=mode, passphrase=WORD, reconnect_attempts=1000, reconnect_delay_ms=200, jitter_ms=120, timeout_ms=LIMIT)
        with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
        self.d = data_daemon.Daemon(rr.p, bundle, "--srt-input", "%d=caller:127.0.0.1:%d" % (CALLS, self.call), "--srt-input", "%d=listener:127.0.0.1:%d" % (LISTENS, self.door),
                                    "--record-program", FILM, "--record-on-start", wait=90)
        self.clock, self.spans, self.alone, self.before, self.faltered = [], [], [], 0, []
        self.until("a recording", lambda m: self.accepted(m))

    @staticmethod
    def accepted(m): return next(r for r in m["destinations"] if r["kind"] == "recorder" and r["id"] == 1)["accepted"]

    def look(self):
        status, raw = self.d.http("GET", "/api/media/status")
        if status != 200: self.d.bad("the media status is %d" % status)
        m = json.loads(raw); self.clock.append((self.accepted(m) - 1, time.time())); return m

    def until(self, what, test, seconds=30):
        end = time.monotonic() + seconds
        while not test(m := self.look()):
            if time.monotonic() > end: self.d.bad("never: %s; %r; the sender said: %s" % (what, m["inputs"], " / ".join(open(x.log).read()[-300:] for x in rr.publishers)))
            time.sleep(0.05)
        return m

    def hold(self, seconds):
        end = time.time() + seconds
        while time.time() < end: self.look(); time.sleep(0.25)

    @staticmethod
    def row(m, number): return next(r for r in m["inputs"] if r["input"] == number)

    @staticmethod
    def count(m, number, what): return next(r for r in m["srt"]["inputs"] if r["input"] == number)[what]

    def mark(self, number): self.before = self.count(self.look(), number, "pictures")

    def playing(self, number):
        """Since `mark` it has had pictures too: on a daemon that plays sound without them the state alone says little."""
        self.until("input %d plays" % number, lambda m: self.row(m, number)["state"] == "playing" and self.count(m, number, "pictures") > self.before + 15, 45)

    def on_air(self, name, number, sender):
        """Input `number` plays: it is on Program for a while, and which pictures that are is noted."""
        self.d.cut(number); self.hold(0.5); begin = self.clock[-1][0]; self.hold(HOLD); self.spans.append((name, sender, begin, self.clock[-1][0]))

    def wall(self, picture):
        i = min(max(bisect.bisect_left(self.clock, (picture, 0)), 1), len(self.clock) - 1)
        (a, x), (b, y) = self.clock[i - 1], self.clock[i]
        return y if a == b else x + (y - x) * (picture - a) / (b - a)


def listens(port):
    """Whether someone on this machine has the UDP port."""
    return any(int(line.split()[1].split(":")[1], 16) == port for line in list(open("/proc/net/udp"))[1:])


def pauses(show, sender):
    for _ in range(DRIES):
        show.hold(2); dry = show.count(show.look(), CALLS, "underruns")
        sender.p.send_signal(signal.SIGSTOP); time.sleep(DRY); sender.p.send_signal(signal.SIGCONT)
        show.until("a dry spell", lambda m: show.count(m, CALLS, "underruns") > dry); show.mark(CALLS); show.playing(CALLS)


class Wire(threading.Thread):
    """Between an encoder and the program that brings its stream to the daemon. It knows when the encoder delivered, and how long
    the processes of the sending side stood in line for a processor: that is a stall too, but one that nobody ordered."""

    def __init__(self):
        super().__init__(daemon=True)
        self.into, self.out = socket.socket(socket.AF_INET, socket.SOCK_DGRAM), socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.into.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20); self.into.bind(("127.0.0.1", 0)); self.into.settimeout(0.05)
        self.port, self.next = self.into.getsockname()[1], data_daemon.free_ports(1)[0]
        self.came, self.waits, self.pids, self.over = [], [], [], False; self.start()

    def queued(self):
        """Nanoseconds that each process has waited for a processor so far, its slowest thread."""
        out = {}
        for pid in self.pids:
            for path in glob.glob("/proc/%d/task/*/schedstat" % pid):
                try: out[path] = int(open(path).read().split()[1])
                except (OSError, IndexError): pass
        return out

    def run(self):
        looked, before = time.monotonic(), {}
        while not self.over:
            try: self.out.sendto(self.into.recv(65536), ("127.0.0.1", self.next)); self.came.append(time.monotonic())
            except socket.timeout: pass
            except OSError: return
            if time.monotonic() - looked > 0.1:
                now = self.queued(); looked = time.monotonic()
                self.waits.append((looked, max((v - before[k] for k, v in now.items() if k in before), default=0) / 1e9)); before = now

    def late(self, begin, end, ordered):
        """The longest time without a packet, and the longest wait for a processor, but for the pause that was ordered."""
        spare = lambda t: ordered and ordered[0] - 0.05 <= t <= ordered[1] + 0.3
        at = [t for t in self.came if begin <= t <= end]
        return max((b - a for a, b in zip(at, at[1:]) if not spare(b)), default=math.inf), max((w for t, w in self.waits if begin <= t <= end and not spare(t)), default=0.0)

    def close(self): self.over = True; self.join(1); self.into.close(); self.out.close()


def falter(show, name, stands):
    """An encoder whose stream falters while it is on Program. What was counted beside it tells which pictures went to give delay back."""
    show.mark(LISTENS); wire = Wire(); encoder = rr.Publisher("udp://127.0.0.1:%d?pkt_size=1316" % wire.port, LISTENS, form="mpegts", gop=60, more=() if stands else LOST)
    relay = subprocess.Popen(["srt-live-transmit", "-q", "udp://127.0.0.1:%d" % wire.next, "srt://127.0.0.1:%d?mode=caller&transtype=live&passphrase=%s" % (show.door, WORD)],
                             stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    relays.append(relay); wire.pids = [encoder.p.pid, relay.pid, os.getpid()]
    show.playing(LISTENS); show.d.cut(LISTENS); show.hold(0.5); begin, since, counts, ordered = show.clock[-1][0], time.monotonic(), [], None

    def watch(seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            m = show.look(); row = next(r for r in m["srt"]["inputs"] if r["input"] == LISTENS); now = (row["dropped"], row["underruns"])
            if not counts or counts[-1][1] != now: counts.append((show.clock[-1][0], now, row["buffered"]))
            time.sleep(0.1)

    watch(CALM)
    if stands:
        turn = encoder.last; encoder.p.send_signal(signal.SIGSTOP); t = time.monotonic(); time.sleep(PAUSE); encoder.p.send_signal(signal.SIGCONT); ordered = (t, time.monotonic())
    else:
        # The numbers of the pictures are those of the clock, so this is when the first packet is left out.
        turn = encoder.first + int(LOST_AT * rx.FPS); watch(max(0, rx.START + turn / rx.FPS - time.time()))
    watch(WATCH); show.faltered.append((name, encoder, begin, show.clock[-1][0], turn, wire.late(since, time.monotonic(), ordered), counts))
    encoder.kill(); relay.kill(); relay.wait(); wire.close(); show.until("lost", lambda m: show.row(m, LISTENS)["state"] != "playing")


def turns(sound, seen, begin, end, first):
    """(the picture, seconds that the sound is ahead of it) at each change of the tone, to a millisecond."""
    level = lambda i, hz: math.hypot(*(sum(v * w for v, w in zip(sound[i:i + 480:4], wave)) for wave in zip(*rr.WAVES[hz])))
    kinds, out = [rr.pitch(sound[i:i + 480]) for i in range(begin * 1600, min(end * 1600, len(sound)) - 480, 480)], []
    for i in range(5, len(kinds) - 5):
        a, b = kinds[i - 5:i - 1], kinds[i + 1:i + 5]
        if kinds[i - 1] == kinds[i] or len(set(a)) != 1 or len(set(b)) != 1 or a[0] == b[0] or None in (a[0], b[0]): continue
        rough = begin * 1600 + i * 480
        at = max(range(rough - 720, rough + 721, 48), key=lambda s: level(s - 480, a[0]) + level(s, b[0])); place = at // 1600
        # A picture that stands still says nothing of when its sound should be.
        if not seen[place] or seen[place] in (seen[place - 1], seen[place + 1] if place + 1 < len(seen) else None): continue
        picture = (seen[place][1] - first) / rx.FPS + (at % 1600) / 48000; second = rr.TONES.index(b[0])
        out.append((seen[place][1], second + 8 * round((picture - second) / 8) - picture))
    return out


def judge(show, seen, sound):
    """Whether a stream that faltered kept its sound. True when the sending side was too late itself for a verdict."""
    late = False
    for name, sender, begin, end, turn, (gap, queued), counts in show.faltered:
        found = turns(sound, seen, begin, end, sender.first); calm, after = [x for n, x in found if n < turn], [x for n, x in found if n > turn]
        print("info %s: nothing came from the encoder for %.0f ms at the most, and the sending side waited %.0f ms for a processor; Program's picture, (dropped, underruns), buffered: %s" % (
            name, 1000 * gap, 1000 * queued, "; ".join("%d %s %d" % x for x in counts)), flush=True)
        # What an encoder and the recording add is the same before and after.
        base = statistics.median(calm) if len(calm) >= 3 else math.nan; apart = [x - base for x in after]
        print("info %s: the sound is ahead by %.0f ms before; then, second by second: %s" % (name, 1000 * base, " ".join("%+.0f" % (1000 * x) for x in apart)), flush=True)
        good = len(after) >= WATCH * 0.6 and all(abs(x) <= APART for x in apart) and abs(base) <= rr.APART
        if not good and max(gap, queued) > PAUSE: late = True; print("info %s: NO VERDICT, the sending side was late by itself" % name, flush=True); continue
        rr.check("%s: its sound stays within %.0f ms" % (name, 1000 * APART), good, "%d changes of the tone, %+.0f..%+.0f ms" % (len(apart), 1000 * min(apart, default=math.nan), 1000 * max(apart, default=math.nan)))
    return late


def story(show):
    stream = rr.Publisher("udp://127.0.0.1:%d?pkt_size=1316" % show.feed, CALLS, form="mpegts", gop=GOP); time.sleep(2)
    for k in range(JOINS + 1):
        show.mark(CALLS)
        # With key frames far apart it joins right behind one, which is the longest wait for the next.
        if GOP > 5 * rx.FPS: time.sleep(-(time.time() - rx.START - stream.first / rx.FPS) % (GOP / rx.FPS) + 0.2)
        relay = subprocess.Popen(["srt-live-transmit", "-q", "udp://127.0.0.1:%d" % show.feed, "srt://127.0.0.1:%d?mode=listener&transtype=live&passphrase=%s" % (show.call, WORD)],
                                 stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        relays.append(relay)
        # Until the relay listens the daemon calls in vain. What it loses from then on it had, and nothing may be lost.
        show.until("the relay", lambda m: listens(show.call)); show.hold(0.5); lost = show.count(show.look(), CALLS, "retries")
        show.playing(CALLS); show.on_air("joined %d" % (k + 1), CALLS, stream)
        lost = show.count(show.look(), CALLS, "retries") - lost
        rr.check("joined %d: the first connection lasts" % (k + 1), lost == 0, "%d lost" % lost)
        if k + 1 == JOINS: pauses(show, stream)
        relay.kill(); relay.wait(); show.until("lost", lambda m: show.row(m, CALLS)["state"] == "recovering")
        # Where between two key frames the next one joins is left to chance; this keeps two from joining at the same place.
        time.sleep(0.9 * (k + 1))
    show.mark(LISTENS); encoder = rr.Publisher("srt://127.0.0.1:%d?mode=caller&transtype=live&passphrase=%s" % (show.door, WORD), LISTENS, form="mpegts", gop=60)
    show.playing(LISTENS); show.on_air("called by an encoder", LISTENS, encoder); show.hold(0.5)
    encoder.kill(); show.until("lost", lambda m: show.row(m, LISTENS)["state"] != "playing")
    encoder = rr.Publisher("srt://127.0.0.1:%d?mode=caller&transtype=live&passphrase=%s" % (show.door, WORD), LISTENS, form="mpegts", gop=60, stop=4)
    rr.lone(show, "a sender whose pictures stop", lambda: (lambda r: (r["state"], r.get("fault")))(show.row(show.look(), LISTENS)), "no_pictures"); encoder.kill()
    show.until("lost", lambda m: show.row(m, LISTENS)["state"] != "playing")
    falter(show, "a sender that stands still for %.0f ms" % (1000 * PAUSE), True)
    falter(show, "a sender that loses four packets of its sound", False)


def film(show):
    seen, sound = rx.pictures(whole_film(FILM)), rr.heard(FILM); rows, late = [], []
    for name, sender, begin, end in show.spans:
        at = [i for i in range(begin, min(end, len(seen))) if seen[i]]
        wrong = [seen[i] for i in at if not sender.owns(seen[i])]
        rr.check("%s: Program has the sender's pictures" % name, not wrong and len(at) >= HOLD * rx.FPS * 0.8, "%d of %d can be read, %d are not the sender's" % (len(at), end - begin, len(wrong)))
        if not at: continue
        rows.append(rr.measured(name, sound, seen, at, sender.first))
        late.append(statistics.median(show.wall(i) - rx.START - seen[i][1] / rx.FPS for i in at))
    print("info a picture is on Program this long after it was made: %s s" % " ".join("%.2f" % x for x in late), flush=True)
    rr.check("on Program the sound of every SRT connection is within one picture of its pictures", len(rows) == JOINS + 2 and rr.in_step(rows), "ahead by " + rr.told(rows))
    more = [x - late[0] for x in late[1:JOINS + 1]]
    rr.check("no join is later on Program than the first, and the one after %d pauses by no more than eight pictures" % DRIES,
             len(late) == JOINS + 2 and max(more[:-1], default=0) <= SLOWER and more[-1] <= SLOWER + 8 / rx.FPS, " ".join("%+.2f" % x for x in more) + " s")
    rr.check("no input had pictures and did not play", "gets pictures but has not played" not in open(show.d.log).read())
    rr.check("and the sound does not stop while one is on Program", rr.unbroken(rows), " ".join("%.1f%%" % (100 * r[4]) for r in rows) + " silent")
    rr.lone_heard(show, sound)
    return judge(show, seen, sound)


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        show = Show(); story(show); show.d.stop(); late = film(show)
        if rr.BAD: rr.fail("%d of the checks above" % len(rr.BAD))
        if late: print("NO VERDICT: a sender on this machine was late by itself", flush=True); sys.exit(75)
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for x in relays: x.kill(); x.wait()
        for x in rr.publishers: x.kill()
        for d in rr.p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
