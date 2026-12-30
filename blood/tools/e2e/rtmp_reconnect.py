"""The story of rtmp_reconnect.sh. The judge knows which connection made a picture, when, and where the tone must change."""
import bisect, hashlib, json, math, os, secrets, signal, statistics, subprocess, sys, threading, time, types
from program_film import whole_film

import data_daemon
import replay_export as rx

WORK, INPUT = os.environ["FM_WORK"], 101
RETURNS, HOLD = int(os.environ.get("RTMP_RETURNS", "5")), float(os.environ.get("RTMP_HOLD_S", "7"))
KEY, WRONG = secrets.token_hex(20), secrets.token_hex(20)
BACK, LOST = 10.0, 3.0  # Seconds until a publisher is on Program again, and until its last picture has left it.
PAUSES, PAUSE = 3, 0.7  # Each empties the daemon's queue once, which then asks for two pictures more.
SLOWER = 0.1  # Seconds beyond those pictures that the next connection may be later on Program. A guess until a run has shown the spread.
APART = 1 / rx.FPS + 0.01  # Seconds between a picture and its sound: one picture, and the step in which the tone is read.
HURRY = ["-max_interleave_delta", "500000"]  # Else FFmpeg keeps the sound of a stream without pictures back for 10 s.
SILENT = 0.03  # The share of a connection that may be without a tone, once it is on Program.
TONES = [400 + 200 * i for i in range(8)]  # One for each second of the stream, so a shift of less than 4 s has one reading.
TAKEOVER = 3.0  # RTMP_DOOR_TAKEOVER_MS
FILM, COPY = WORK + "/program.mp4", WORK + "/rec/pub.mp4"
MARKS, STRANGER = (101, 102), 103  # Connections that must be shown take turns; a refused one has a mark of its own.
BAD = []


def fail(why): raise RuntimeError(why)
def passed(what): print("PASS " + what, flush=True)
def check(what, good, more=""):
    """A failure is told at once and ends the run last, so that one run judges everything."""
    print(("PASS " if good else "FAIL ") + what + (" | %s" % more if more else ""), flush=True)
    if not good: BAD.append(what)


p = types.SimpleNamespace(RUN=WORK, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})
publishers, radios = [], []


class Publisher(threading.Thread):
    """FFmpeg as an encoder. Its pictures carry the wall clock's frame number; `wait` keeps it from connecting until `go`."""

    def __init__(self, url, mark, size=None, wait=False, form="flv", gop=60, stop=None, more=()):
        super().__init__(daemon=True)
        self.stop = stop  # Seconds after which the pictures end and the sound goes on.
        self.mark, self.size, self.first, self.last, self.gate = mark, size or (rx.W, rx.H), None, None, threading.Event()
        self.log = "%s/publisher%d.log" % (WORK, len(publishers))
        # Every tone is whole at each second, so the change makes no click.
        t = "(t+0.2)" if os.environ.get("RTMP_BREAK") == "sound" else "t"
        tone = "0.2*sin(2*PI*(400+200*mod(floor(%s),8))*t)" % t
        self.began = time.time()
        self.p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "%dx%d" % (rx.W, rx.H), "-r", str(rx.FPS), "-i", "pipe:0",
                                   "-re", "-f", "lavfi", "-i", "aevalsrc='%s|%s':s=48000" % (tone, tone), *(["-vf", "scale=%d:%d:flags=neighbor" % size] if size else []),
                                   "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-crf", "16", "-g", str(gop), "-keyint_min", str(gop), "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k",
                                   *(HURRY if stop else []), *more, "-f", form, url], stdin=subprocess.PIPE, stderr=open(self.log, "w"))
        publishers.append(self)
        if not wait: self.gate.set()
        self.start()

    def run(self):
        self.gate.wait()
        n = int((time.time() - rx.START) * rx.FPS) + 1; self.first, self.last = n, n - 1
        try:
            while not self.stop or n - self.first < self.stop * rx.FPS:
                time.sleep(max(0, rx.START + n / rx.FPS - time.time()))
                self.p.stdin.write(rx.picture(self.mark, n)); self.last = n; n += 1
            self.p.stdin.close()
        except (BrokenPipeError, ValueError): pass

    def kill(self):
        self.p.kill(); self.p.wait(); self.gate.set(); self.ended = time.time()

    def owns(self, seen): return seen[0] == self.mark and self.first is not None and self.first <= seen[1] <= self.last


class Show:
    def __init__(self):
        bundle = WORK + "/show.freemix"; rx.build_show(bundle)
        self.port = data_daemon.free_ports(1)[0]
        with open(bundle + "/project.json") as f: whole = json.load(f)
        project = whole["project"]
        project["inputs"] = [r for r in project["inputs"] if r["id"]["value"] <= INPUT]
        project["input_audio_strips"] = [s for s in project["input_audio_strips"] if s["input"]["value"] <= INPUT]
        net = next(r for r in project["inputs"] if r["id"]["value"] == INPUT)["kind"]["NetworkStream"]["config"]
        net.update(url="rtmp://127.0.0.1:%d/live" % self.port, transport="Auto", mode="Listener", reconnect_attempts=1000)
        with open(bundle + "/project.json", "w") as f: json.dump(whole, f)
        os.makedirs(WORK + "/rec"); grant = WORK + "/rtmp.json"
        with open(os.open(grant, os.O_CREAT | os.O_WRONLY, 0o600), "w") as f:
            json.dump({"version": 1, "port": self.port, "publishers": [{"input": INPUT, "app": "live", "key_sha256": hashlib.sha256(KEY.encode()).hexdigest(), "channels": 2}]}, f)
        self.d = data_daemon.Daemon(p, bundle, "--rtmp-publishers", grant, "--rtmp-record", "%d=%s" % (INPUT, COPY), "--record-program", FILM, "--record-on-start", wait=90)
        self.clock, self.said, self.shown, self.alone, self.paused = [], "", [], [], None
        self.until("a recording", lambda s: s["recorder"]["accepted"]); self.steps = []

    def url(self, key): return "rtmp://127.0.0.1:%d/live/%s" % (self.port, key)

    def look(self):
        """What the daemon says of the input now. Each look also ties the recorder's count of pictures to the wall clock."""
        for _ in range(20):
            status, raw = self.d.http("GET", "/api/media/status")
            if status == 200: break
            time.sleep(0.1)
        else: self.d.bad("the media status is %d" % status)
        m = json.loads(raw); self.said = raw.decode(); recorder = next(r for r in m["destinations"] if r["kind"] == "recorder" and r["id"] == 1)
        self.clock.append((recorder["accepted"] - 1, time.time()))
        pub = m["publishers"]; own = next(r for r in pub["inputs"] if r["input"] == INPUT); row = next(r for r in m["inputs"] if r["input"] == INPUT)
        return {"state": row["state"], "offline": row.get("offline"), "fault": row.get("fault"), "door": own["state"], "generation": own["generation"], "underruns": own["underruns"], "decoders": own["decoders"], "pictures": own["pictures"],
                "refused": pub["refused"], "refusal": pub["refusal"], "recording": pub["recordings"][0], "recorder": recorder}

    def until(self, what, test, seconds=30):
        end = time.monotonic() + seconds
        while not test(s := self.look()):
            if time.monotonic() > end: self.d.bad("never: %s; last %r; publishers said: %s" % (what, s, " / ".join(open(x.log).read()[-300:] for x in publishers[-2:])))
            time.sleep(0.05)
        return s

    def hold(self, seconds):
        end = time.time() + seconds
        while time.time() < end: self.look(); time.sleep(0.25)

    def wall(self, picture):
        """The wall clock when the show made this picture of the recording."""
        i = bisect.bisect_left(self.clock, (picture, 0))
        if i in (0, len(self.clock)): fail("picture %d is outside of what was watched" % picture)
        (a, x), (b, y) = self.clock[i - 1], self.clock[i]
        return y if a == b else x + (y - x) * (picture - a) / (b - a)

    def accept(self, publisher, generation):
        """Also notes where the time went: the encoder's own start, then the daemon's decoder, then its queue."""
        before = self.look(); s = self.until("publisher %d connected" % (len(self.shown) + 1), lambda s: s["generation"] == generation); door = time.time()
        self.until("a decoded picture", lambda s: s["pictures"] > before["pictures"]); decoded = time.time()
        s = self.until("publisher %d on air" % (len(self.shown) + 1), lambda s: s["generation"] == generation and s["state"] == "playing" and s["door"] == "live" and not s["offline"] and not s["fault"])
        self.steps.append((door - publisher.began, decoded - door, time.time() - decoded, s["decoders"] - before["decoders"])); self.shown.append(publisher); return s

    def turned_away(self, publisher, words, reason, before):
        """FFmpeg must end with the server's words, and the daemon must count one more refusal and no more connections."""
        s = self.until("a refusal", lambda s: s["refused"] > before["refused"] or s["generation"] != before["generation"]); at = time.time()
        good = s["refused"] == before["refused"] + 1 and s["refusal"] == reason and s["generation"] == before["generation"]
        try: code = publisher.p.wait(20)
        except subprocess.TimeoutExpired: fail("a refused FFmpeg still runs: %r" % s)
        text = open(publisher.log).read()
        if not good or code == 0 or words not in text: fail("not refused as `%s`: FFmpeg %d %r, the daemon %r" % (reason, code, text[-300:], s))
        return at


def pauses(show, publisher):
    for _ in range(PAUSES):
        s = show.look(); publisher.p.send_signal(signal.SIGSTOP); time.sleep(PAUSE); publisher.p.send_signal(signal.SIGCONT)
        show.until("a dry spell", lambda now: now["underruns"] > s["underruns"])
        show.until("on air after a pause", lambda now: now["state"] == "playing" and now["pictures"] > s["pictures"] + PAUSE * rx.FPS + 15); show.hold(1)


def story(show):
    first = Publisher(show.url(KEY), MARKS[0]); show.accept(first, 1); show.d.cut(INPUT); show.hold(HOLD)
    lost, back = [], []
    for i in range(RETURNS):
        old = show.shown[-1]
        if i + 1 == RETURNS: pauses(show, old); show.paused = i
        before = show.look(); old.kill()
        s = show.until("lost", lambda s: s["state"] == "recovering" and s["door"] == "waiting", 10); lost.append(time.time() - old.ended)
        if str(s["offline"]).replace("_", "").lower() != "networkunavailable" or s["generation"] != before["generation"]: fail("lost, but %r" % s)
        show.turned_away(Publisher(show.url(WRONG), STRANGER), "Stream key rejected", "key", s)
        s = show.look()
        if s["state"] != "recovering" or s["door"] != "waiting": fail("a wrong key moved the input: %r" % s)
        new = Publisher(show.url(KEY), MARKS[(i + 1) % 2], gop=60 if i % 2 else 15); show.accept(new, before["generation"] + 1); back.append(time.time() - new.began); show.hold(HOLD)
    check("status: %d of %d kills are `recovering` with NetworkUnavailable, and `playing` once the publisher is back" % (len(back), RETURNS), len(back) == RETURNS,
          "lost after %s s, live after %s s" % (" ".join("%.2f" % x for x in lost), " ".join("%.2f" % x for x in back)))
    check("a wrong key is refused in the pause of each return, in words, and leaves the input waiting", True, "%d times `Stream key rejected`" % RETURNS)

    live, s = show.shown[-1], show.look()
    show.turned_away(Publisher(show.url(WRONG), STRANGER), "Stream key rejected", "key", s); s = show.look()
    show.turned_away(Publisher(show.url(KEY), STRANGER), "Already publishing", "busy", s); s = show.look()
    check("while a publisher sends, a wrong key and a second publisher with the right one are refused", s["state"] == "playing" and live.p.poll() is None, "%r" % s["state"])

    # Three that are ready to connect at once, because FFmpeg takes a time of its own to start.
    early = [Publisher(show.url(KEY), STRANGER, wait=True) for _ in range(2)]; heir = Publisher(show.url(KEY), MARKS[len(show.shown) % 2], wait=True, gop=15); show.hold(3)
    s = show.look(); live.p.send_signal(signal.SIGSTOP); silent = time.time(); seen = []
    for one, after in zip(early, (0.2, 1.6)):
        time.sleep(max(0, silent + after - time.time())); one.gate.set()
        at = show.turned_away(one, "Already publishing", "busy", s) - silent; s = show.look()
        if at < TAKEOVER: seen.append(at)
        else: print("info a second publisher was only refused after %.2f s, which says nothing of the %.0f s" % (at, TAKEOVER), flush=True); break
    check("a publisher that falls silent keeps its place at first", bool(seen), "refused after %s s of silence" % " ".join("%.2f" % x for x in seen))
    time.sleep(max(0, silent + TAKEOVER + 0.5 - time.time())); heir.began = time.time(); heir.gate.set(); s = show.accept(heir, s["generation"] + 1); took = time.time() - silent
    # Until then its last picture stood still on Program, as it does for any publisher that is connected.
    live.ended = time.time(); live.p.send_signal(signal.SIGCONT)
    try: code = live.p.wait(30)
    except subprocess.TimeoutExpired: fail("the replaced FFmpeg still sends")
    show.hold(HOLD); now = show.look()
    check("after %.0f s of silence a second publisher with the same key takes over, and the old one is cut off when it wakes" % TAKEOVER, code != 0 and now["generation"] == s["generation"] and now["state"] == "playing",
          "on air %.2f s after the last picture, the old FFmpeg ended with %d" % (took, code))

    heir.kill(); show.until("lost", lambda s: s["state"] == "recovering", 10)
    wide = Publisher(show.url(KEY), MARKS[len(show.shown) % 2], size=(2 * rx.W, 2 * rx.H)); show.accept(wide, s["generation"] + 1); show.hold(HOLD)
    wide.kill(); show.until("lost", lambda s: s["state"] == "recovering", 10); show.hold(1)
    s = show.until("the last copy to end", lambda s: s["recording"]["state"] == "waiting" and s["recording"]["files"] >= len(show.shown), 20)
    check("the daemon counts one copy for each connection, all complete", s["recording"]["files"] == len(show.shown) == s["generation"] and s["recording"]["complete"] and not s["recording"]["lost"], s["recording"])
    radio(show); s = show.look()
    r = s["recorder"]; print("info the recorder took %d pictures, dropped %s, repeated %s; %d underruns" % (r["accepted"], r.get("dropped"), r.get("repeated"), s["underruns"]), flush=True)
    log = open(show.d.log).read()
    check("no key is in the daemon's log or status", all(k not in log + show.said for k in (KEY, WRONG)))


def lone(show, name, read, fault):
    """A publisher whose sound plays without pictures. `read` gives the input's state and fault; what Program had is judged later."""
    began, said, good = time.time(), [], False
    while not good and time.time() - began < 25:
        now = read(); good = now == ("playing", fault)
        if not said or said[-1] != now: said.append(now)
        time.sleep(0.05)
    # With a fault to tell, the wait before it must have been told too.
    good = good and (not fault or "buffering" in [x[0] for x in said])
    check("%s: `playing` with the fault %s" % (name, fault), good, "after %.1f s, by way of %s" % (time.time() - began, " > ".join("%s/%s" % x for x in said)))
    show.hold(1); a = show.clock[-1][0]; show.hold(5); show.alone.append((name, a, show.clock[-1][0], read() == ("playing", fault)))


def lone_heard(show, sound):
    for name, a, b, still in show.alone:
        kinds = [pitch(sound[i:i + 480]) for i in range(a * 1600, min(b * 1600, len(sound)) - 480, 480)]
        check("%s: heard on Program without a hole" % name, still and len(kinds) > 300 and kinds.count(None) <= SILENT * len(kinds), "%d of %d times 10 ms are silent" % (kinds.count(None), len(kinds)))


def radio(show):
    """Sound and no pictures at all; pictures announced and none sent; pictures that stop while the sound goes on."""
    read = lambda: (lambda s: (s["state"], s["fault"]))(show.look())
    show.end = show.clock[-1][0]; tone = ["-re", "-f", "lavfi", "-i", "aevalsrc='0.2*sin(2*PI*600*t)|0.2*sin(2*PI*600*t)':s=48000"]
    clip = WORK + "/clip.mp4"
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30", "-t", "2", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", clip], check=True)
    # `noise=drop=1` leaves out every packet, after the header that announces them.
    for name, words, fault in (("a publisher of sound alone", tone + ["-c:a", "aac"], None),
                               ("a publisher that announces pictures and sends none", ["-i", clip, *tone, "-map", "0:v", "-map", "1:a", "-c:v", "copy", "-bsf:v", "noise=drop=1", "-c:a", "aac", *HURRY], "no_pictures")):
        one = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", *words, "-f", "flv", show.url(KEY)], stderr=open(WORK + "/radio.log", "a")); radios.append(one)
        lone(show, name, read, fault); one.kill(); one.wait(); show.until("lost", lambda s: s["state"] == "recovering", 10)
    one = Publisher(show.url(KEY), MARKS[0], stop=4); lone(show, "a publisher whose pictures stop", read, "no_pictures"); one.kill()
    show.until("the last copy to end", lambda s: s["recording"]["state"] == "waiting", 20)


def film(show):
    """Program itself: who is on it, when, and with which sound."""
    seen, sound = rx.pictures(whole_film(FILM)), heard(FILM)
    order, places = [], {}
    for i, one in enumerate(seen[:show.end]):
        if one is None: continue
        who = next((k for k, x in enumerate(show.shown) if x.owns(one)), None)
        if who is None: fail("picture %d of Program is %r, which no accepted publisher sent" % (i, one))
        places.setdefault(who, []).append(i)
        if not order or order[-1] != who: order.append(who)
    check("Program shows every accepted connection once, in order, and nothing from a refused one", order == list(range(len(show.shown))), "%d connections in %d pictures" % (len(order), len(seen)))
    backwards = [k for k, at in places.items() if any(seen[b][1] < seen[a][1] for a, b in zip(at, at[1:]))]
    check("no connection's pictures run backwards", not backwards and all(len(at) >= HOLD * rx.FPS / 2 for at in places.values()), "%s pictures shown" % " ".join(str(len(at)) for at in places.values()))
    gone = [show.wall(places[k][-1]) - x.ended for k, x in enumerate(show.shown)]
    check("a lost publisher's last picture leaves Program", max(gone) <= LOST, "after %s s" % " ".join("%.2f" % g for g in gone))
    back = [show.wall(places[k][0]) - show.shown[k].began for k in range(1, len(show.shown))]
    check("every return is on Program within %.0f s of the encoder's start" % BACK, len(back) == RETURNS + 2 and max(back) <= BACK, "after %s s; the last two are the takeover and the other picture size" % " ".join("%.2f" % b for b in back))
    print("info the encoder's start until it was connected, then until the daemon had a decoded picture, then until it played (and decoders started): "
          + "; ".join("%d: %.2f + %.2f + %.2f s (%d)" % (k + 1, *x) for k, x in enumerate(show.steps)), flush=True)
    late = [statistics.median(show.wall(i) - rx.START - seen[i][1] / rx.FPS for i in at[len(at) // 2:]) for at in places.values()]
    print("info a picture is on Program this long after it was made: %s s" % " ".join("%.2f" % x for x in late), flush=True)
    if show.paused is not None and len(late) > show.paused + 1:
        more = late[show.paused + 1] - late[0]
        check("a publisher that comes after %d pauses is later on Program than the first by no more than %d pictures" % (PAUSES, 2 * PAUSES), more <= SLOWER + 2 * PAUSES / rx.FPS, "%+.2f s" % more)
    rows = [measured(k + 1, sound, seen, at, show.shown[k].first) for k, at in places.items()]
    check("on Program the sound of every connection is within one picture of its pictures", in_step(rows), "ahead by " + told(rows))
    check("and the sound does not stop while a connection is on Program", unbroken([r for r in rows if r[0] - 1 != show.paused]), " ".join("%.1f%%" % (100 * r[4]) for r in rows) + " silent; number %d was paused" % ((show.paused or 0) + 1))
    lone_heard(show, sound)
    return seen, places


def heard(path):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-af", "pan=mono|c0=c0,aresample=48000:async=1:first_pts=0", "-f", "f32le", "-"], capture_output=True, check=True).stdout
    return rx.struct.unpack("<%df" % (len(raw) // 4), raw)


WAVES = {hz: [(math.sin(2 * math.pi * hz * i / 12000), math.cos(2 * math.pi * hz * i / 12000)) for i in range(120)] for hz in TONES}


def pitch(x):
    """The tone of 10 ms of sound, or None."""
    x = x[::4]
    level, hz = max((math.hypot(sum(v * a for v, (a, _) in zip(x, w)), sum(v * b for v, (_, b) in zip(x, w))) / 60, hz) for hz, w in WAVES.items())
    return hz if level > 0.05 else None


def edges(sound, seen, at, first):
    """Seconds that the sound is ahead of the pictures at each change of the tone, and the share of 10 ms without a tone until
    the last picture comes: a lost connection's last picture stands still on Program, and nothing is heard with it."""
    begin, step = at[0] * 1600, 480
    kinds = [pitch(sound[i:i + step]) for i in range(begin, min((at[-1] + 1) * 1600, len(sound)) - step, step)]
    out = []
    for i in range(5, len(kinds) - 5):
        a, b = kinds[i - 5:i - 1], kinds[i + 1:i + 5]
        if kinds[i - 1] == kinds[i] or len(set(a)) != 1 or len(set(b)) != 1 or a[0] == b[0] or None in (a[0], b[0]): continue
        sample = begin + i * step; place = sample // 1600
        if not seen[place]: continue
        picture = (seen[place][1] - first) / rx.FPS + (sample % 1600) / 48000; second = TONES.index(b[0])
        out.append(second + 8 * round((picture - second) / 8) - picture)
    last = next(i for i in at if seen[i][1] == seen[at[-1]][1]); live = kinds[:max(1, (last - at[0]) * 1600 // step)]
    return out, live.count(None) / max(1, len(live))


def told(rows): return "; ".join("%s: %+.0f..%+.0f ms in %d changes, %.0f%% still" % (k, 1000 * a, 1000 * b, n, 100 * q) for k, a, b, n, q in rows)
def in_step(rows): return bool(rows) and all(n >= 3 and -APART <= a and b <= APART for _, a, b, n, _ in rows)
def unbroken(rows): return bool(rows) and all(q <= SILENT for _, _, _, _, q in rows)


def measured(name, sound, seen, at, first):
    offsets, still = edges(sound, seen, at, first)
    return name, min(offsets, default=math.inf), max(offsets, default=math.inf), len(offsets), still


def copies(show, seen, places):
    """--rtmp-record: what each connection sent, in a file of its own."""
    rows, steps = [], []
    for k, x in enumerate(show.shown):
        path = COPY if k == 0 else "%s-%03d.mp4" % (COPY[:-4], k + 1)
        r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "stream=width,height", "-of", "csv=p=0", path], capture_output=True, text=True)
        size = tuple(map(int, r.stdout.strip().strip(",").split(","))) if r.stdout.strip() else None
        got = rx.pictures(path); numbers = [g[1] for g in got if g]; most = max(seen[i][1] for i in places[k])
        whole = bool(got) and len(numbers) == len(got) and all(x.owns(g) for g in got) and numbers == list(range(x.first, x.first + len(got)))
        sound = heard(path) if whole else []; tone = len(sound) / 48000
        if r.returncode or r.stderr or size != x.size or not whole or numbers[-1] < most or abs(tone - len(got) / rx.FPS) > 0.5:
            fail("copy %d: ffprobe %r %s, %r, %d pictures of which %d read, first %r of %d, last %r, Program had %d, %.2f s of sound" % (k + 1, r.returncode, r.stderr[-200:], size, len(got), len(numbers), numbers[:1], x.first, numbers[-1:], most, tone))
        rows.append("%dx%d %d" % (*size, len(got))); steps.append(measured(k + 1, sound, got, list(range(len(got))), x.first))
    # Of the three without pictures only the one whose pictures stopped has a copy, because a copy begins with a key frame.
    extra = [f for f in os.listdir(WORK + "/rec") if f.endswith(".mp4")]
    check("--rtmp-record keeps one playable file for each connection, with every picture from its first to the last that Program had, and its sound", len(rows) == len(show.shown) == len(extra) - 1, "; ".join(rows))
    check("in those files sound and pictures are within one picture", len(steps) == len(show.shown) and in_step(steps), "ahead by " + told(steps))


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        show = Show(); story(show); show.d.stop()
        copies(show, *film(show))
        if BAD: fail("%d of the checks above" % len(BAD))
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for x in publishers: x.kill()
        for x in radios: x.kill(); x.wait()
        for d in p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
