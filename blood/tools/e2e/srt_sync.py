"""The story of srt_sync.sh, with the publisher and the judge of rtmp_reconnect.py."""
import bisect, json, os, secrets, signal, statistics, subprocess, sys, time
from program_film import whole_film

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
        self.clock, self.spans, self.alone, self.before = [], [], [], 0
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


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        show = Show(); story(show); show.d.stop(); film(show)
        if rr.BAD: rr.fail("%d of the checks above" % len(rr.BAD))
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for x in relays: x.kill(); x.wait()
        for x in rr.publishers: x.kill()
        for d in rr.p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
