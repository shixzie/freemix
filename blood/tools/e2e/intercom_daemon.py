"""Intercom channels in the real daemon. See intercom_daemon.sh.

Ana and Bo are on channel 1, Cy is a guest beside them. Each says a tone of their own, the operator a fourth one
through the control session, as Studio's microphone does. Program is a silent input all the time."""
import base64, select, ssl, struct
from rtc_lib import *
from program_film import whole_film

with open("pkgs/protocol/version.blood") as f:
    text = f.read()
VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text).group(1)) for k in ("major", "minor")}

ANA, BO, CY, OPERATOR = 620, 1130, 1690, 900
TONES = {"Ana": ANA, "Bo": BO, "Cy": CY, "the operator": OPERATOR}

# The sound a guest hears and the sound their microphone gives, in this computer's clock.
EARS = """(()=>{const c=globalThis.__ctx=new AudioContext({sampleRate:48000});
const tap=(track)=>{const a=c.createAnalyser();a.fftSize=8192;a.smoothingTimeConstant=0;const s=c.createAnalyser();s.fftSize=256;
  const n=c.createMediaStreamSource(new MediaStream([track]));n.connect(a);n.connect(s);return {a,s,log:[]};};
const pc=__peers.at(-1);
globalThis.__in=tap(pc.getReceivers().find(r=>r.track.kind==='audio').track);
globalThis.__out=tap(pc.getSenders().find(r=>r.track&&r.track.kind==='audio').track);
const b=new Float32Array(256);
setInterval(()=>{const t=performance.timeOrigin+performance.now();for(const x of [__in,__out]){x.s.getFloatTimeDomainData(b);let e=0;for(const v of b)e+=v*v;x.log.push([t,Math.sqrt(e/256)]);if(x.log.length>4000)x.log.shift();}},5);
globalThis.__tones=(hz)=>{const b=new Float32Array(8192);__in.a.getFloatTimeDomainData(b);
  return hz.map(f=>{let s=0,c=0;for(let i=0;i<8192;i++){const w=1-Math.cos(2*Math.PI*i/8192),p=2*Math.PI*f*i/48000;s+=w*b[i]*Math.sin(p);c+=w*b[i]*Math.cos(p);}return 2*Math.hypot(s,c)/8192;});};
})()"""


def tone(samples, hz, rate=48000):
    n = len(samples)
    s = c = 0.0
    for i, v in enumerate(samples):
        w = v * (1 - math.cos(2 * math.pi * i / n))
        s += w * math.sin(2 * math.pi * hz * i / rate)
        c += w * math.cos(2 * math.pi * hz * i / rate)
    return 2 * math.hypot(s, c) / n


def loud(samples):
    return math.sqrt(2 * sum(v * v for v in samples) / len(samples))


class Crew(Studio):
    def shape(self, p):
        super().shape(p)
        # Program stays on a silent colour, so whatever is heard is intercom.
        for row, strip in ((r, s) for r in p["inputs"] for s in p["input_audio_strips"] if s["input"] == r["id"]):
            if row["id"]["value"] == 1:
                row["kind"] = "Color"
            if row["id"]["value"] in self.inputs:
                strip["state"]["sends"]["master"] = False


class Operator(threading.Thread):
    """Studio's side of the talk desk: one lease, 20 ms of a tone at a time. It sends as Studio does
    (pkgs/routing/talkback_link.blood): sound that has waited for more than 120 ms is left out, and no more than 12 posts are
    without an answer. So after a stall it does not catch up with everything at once, which the daemon refuses as `Busy`.
    Unlike Studio it also posts while no key is down, and a refusal ends it, as does a post without an answer for as long as
    a lease lasts. intercom_operator_tests.py tries it without a daemon."""
    HELD, UNANSWERED, PATIENCE = 6, 12, 2.0        # blocks of sound, posts, seconds
    DAEMON, SCRIPT = "the daemon did not answer", "this script was late"

    def __init__(self, studio):
        super().__init__(daemon=True)
        self.s = socket.create_connection(("127.0.0.1", studio.control), 10)
        self.n, self.lease, self.key, self.frame, self.levels, self.level = 0, None, 0, 0, [], 0.0
        self.on, self.first, self.lock, self.why = True, None, threading.Lock(), None    # first: when the microphone made the first loud sample
        self.slow = []   # when each block was with the daemon, and how late
        self.left_out = []   # when a block was left out, and why
        self.news = threading.Condition()
        self.posted, self.answers, self.ended = {}, {}, None    # sound without an answer: due and sent; other answers; why nothing more comes
        self.s.sendall(("Bearer %s\n" % studio.keys["OPERATOR"]).encode())
        self.say({"Handshake": {"0": {"protocol": VERSION, "build": "0.1.0", "client_type": "Studio", "desired_role": "Operator", "resume_cursor": None}}})
        threading.Thread(target=self.listen, daemon=True).start()
        status = self.ask("Status")["Status"]["0"]
        status = self.ask({"Claim": {"run": status["run"]}})["Status"]["0"]
        self.lease, self.key = status["lease"], status["key"]
        if not self.lease:
            raise Failed("no lease: %s" % status)

    @property
    def level(self):
        return self.levels[-1][1]

    @level.setter
    def level(self, value):
        """Counts from now on, however late the sender's thread comes to it."""
        self.levels = self.levels[-50:] + [(time.monotonic(), value)]

    def level_at(self, moment):
        return next((v for t, v in reversed(self.levels) if t <= moment), self.levels[0][1])

    def say(self, message):
        with self.lock:
            self.s.sendall((json.dumps({"Client": {"0": message}}, separators=(",", ":")) + "\n").encode())

    def listen(self):
        """Heartbeats are answered, everything else that is no answer is passed over."""
        held, why = b"", "the control session ended"
        self.s.settimeout(0.5)
        try:
            while self.on:
                try:
                    part = self.s.recv(65536)
                except socket.timeout:
                    continue
                if not part:
                    break
                *lines, held = (held + part).split(b"\n")
                for text in lines:
                    self.take(json.loads(text))
        except (OSError, ValueError) as e:
            why = repr(e)
        with self.news:
            if self.on:
                self.ended = why
            self.news.notify_all()

    def take(self, got):
        beat, answer = deep_row(got, "Heartbeat"), deep_row(got, "Talkback")
        if beat:
            self.say({"HeartbeatAcknowledgement": {"0": {"server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.monotonic() * 1000)}}})
        if answer:
            with self.news:
                due = self.posted.pop(answer["request_id"], (None,))[0]
                if due is None:
                    self.answers[answer["request_id"]] = answer["answer"]
                else:
                    self.slow.append((time.time(), time.monotonic() - due))
                    if "Refused" in answer["answer"] and not self.why:
                        self.why = "a block of sound was refused: %s" % answer["answer"]
                self.news.notify_all()

    def request(self, action, due=None):
        """`due` is for sound: the moment at which its microphone had it."""
        with self.news:
            self.n += 1
            name = "op-%d" % self.n
            if due is not None:
                self.posted[name] = due, None
        self.say({"Talkback": {"0": {"request_id": name, "action": action}}})
        with self.news:
            if name in self.posted:
                self.posted[name] = due, time.monotonic()
        return name

    def unheard(self):
        """Whether the daemon said nothing that still waits to be read here: then its silence is not this script's lateness."""
        return not select.select([self.s], [], [], 0)[0]

    def ask(self, action):
        name = self.request(action)
        with self.news:
            self.news.wait_for(lambda: name in self.answers or self.ended, 10)
            if name not in self.answers:
                raise Failed(self.ended or "no answer in 10 s to %s" % str(action)[:200])
            answer = self.answers.pop(name)
        if "Refused" in answer:
            raise Failed("refused: %s for %s" % (answer, str(action)[:200]))
        return answer

    def missing(self, since=0):
        """How many blocks were left out since then."""
        return sum(now >= since for now, _ in list(self.left_out))

    def lateness(self, since=0):
        """For every script to print: it tells whose stall it was."""
        causes = [cause for now, cause in list(self.left_out) if now >= since]
        return "the operator's blocks were %.0f ms late at most, %d left out because %s, %d because %s" % (
            max((1000 * late for now, late in list(self.slow) if now >= since), default=-1),
            causes.count(self.DAEMON), self.DAEMON, causes.count(self.SCRIPT), self.SCRIPT)

    def talk(self, channel, on):
        status = self.ask({"TalkChannel": {"lease": self.lease, "channel": channel, "on": on}})["Status"]["0"]
        self.key = status["key"]
        return status

    def run(self):
        begin, wall, blocks, held = time.monotonic(), time.time(), 0, []
        try:
            while self.on and not self.why:
                now = time.monotonic()
                while begin + blocks * 0.02 <= now:
                    # A microphone's block ends when it is due, also if this thread comes later or the block is never sent.
                    level = self.level_at(begin + blocks * 0.02)
                    held.append((blocks * 960, blocks * 0.02, level))
                    if level and self.first is None:
                        self.first = wall + blocks * 0.02 - 0.02
                    blocks += 1
                if len(held) > self.HELD:
                    # With as many posts open as there may be, being on time would not have helped.
                    waits = len(self.posted) >= self.UNANSWERED and self.unheard()
                    self.left_out += [(time.time(), self.DAEMON if waits else self.SCRIPT)] * (len(held) - self.HELD)
                    del held[:-self.HELD]
                with self.news:
                    oldest = min((sent for _, sent in self.posted.values() if sent), default=now)
                if now - oldest > self.PATIENCE and self.unheard():
                    raise Failed("no answer to sound for %.1f s" % (now - oldest))
                while held and len(self.posted) < self.UNANSWERED:
                    self.frame, due, level = held.pop(0)
                    pcm = b"".join(struct.pack("<h", int(32767 * level * math.sin(2 * math.pi * OPERATOR * (self.frame + i) / 48000))) for i in range(960))
                    self.request({"Exchange": {"lease": self.lease, "key": self.key, "sound": {"first_frame": self.frame, "pcm": base64.urlsafe_b64encode(pcm).decode().rstrip("=")}}}, begin + due)
                if self.ended and self.on:
                    raise Failed(self.ended)
                pause = begin + blocks * 0.02 - time.monotonic()
                if held:
                    with self.news:
                        self.news.wait_for(lambda: len(self.posted) < self.UNANSWERED or self.ended or self.why, max(0, pause))
                elif pause > 0:
                    time.sleep(pause)
        except (Failed, OSError, ValueError) as e:
            if self.on:
                self.why = self.why or str(e)


def deep_row(value, name):
    if isinstance(value, dict):
        if name in value:
            return value[name].get("0", value[name]) if isinstance(value[name], dict) else value[name]
        return next((r for r in (deep_row(v, name) for v in value.values()) if r), None)
    return None


class Listener(threading.Thread):
    """What the listen-only page does: the packets it has not had, every 20 ms, with a viewer's key."""
    def __init__(self, studio, channel):
        super().__init__(daemon=True)
        self.link = http_link(studio)
        self.head = {"Authorization": "Bearer " + studio.keys["VIEWER"]}
        self.channel, self.after, self.packets, self.on, self.lost, self.status, self.why = channel, 0, [], True, 0, None, None

    def get(self, path):
        self.link.request("GET", path, headers=self.head)
        r = self.link.getresponse()
        return r.status, r.read()

    def run(self):
        try:
            while self.on:
                self.status, body = self.get("/api/monitor/intercom?channel=%d&after=%d" % (self.channel, self.after))
                now = time.time()
                for at in range(0, len(body) if self.status == 200 else 0, 1936):
                    serial, frame = struct.unpack_from("<QQ", body, at)
                    if self.after and serial != self.after + 1:
                        self.lost += serial - self.after - 1
                    self.after = serial
                    self.packets.append((now, frame, struct.unpack_from("<960h", body, at + 16)))
                time.sleep(0.02)
        except (OSError, struct.error) as e:
            self.why = repr(e)

    def last(self, seconds):
        """The newest packets, as samples."""
        return [v / 32768 for _, _, p in self.packets[-int(seconds * 50):] for v in p]

    def level(self, hz):
        return tone(self.last(0.2), hz)

    def steady(self):
        """The level of a steady tone in the newest 25 packets, and how many are not at it."""
        levels = [loud([v / 32768 for v in p]) for _, _, p in self.packets[-25:]]
        usual = sorted(levels)[len(levels) // 2]
        return usual, sum(abs(v - usual) > usual * 0.05 for v in levels)

    def loud(self):
        """The amplitude of the only tone there is, from its power: a gap shows, and the correction of the microphone's
        clock, which moves the tone by a hertz or two, does not matter."""
        return loud(self.last(0.5))

    def onset(self, since):
        """When the first loud packet was in the page's hands, and where in it the sound begins."""
        for now, _, p in self.packets:
            if now >= since:
                for i, v in enumerate(p):
                    if abs(v) > 1500:
                        return now, i
        return None


class Loudspeaker(threading.Thread):
    """A sound device of its own, and what comes out of it. Each part has the time at which it was heard."""
    def __init__(self, name):
        super().__init__(daemon=True)
        self.name_, self.on, self.parts = name, True, []
        subprocess.run(["pactl", "load-module", "module-null-sink", "sink_name=" + name, "rate=48000", "channels=2"], check=True, stdout=subprocess.DEVNULL)
        self.child = subprocess.Popen(["parec", "--raw", "--format=s16le", "--rate=48000", "--channels=1", "--latency-msec=10", "--device=%s.monitor" % name], stdout=subprocess.PIPE)
        self.start()

    def run(self):
        while self.on:
            got = self.child.stdout.read(960)
            if len(got) < 960:
                return
            self.parts.append((time.time(), struct.unpack("<480h", got)))

    def last(self, seconds):
        return [v / 32768 for _, p in self.parts[-int(seconds * 100):] for v in p]

    def level(self, hz):
        return tone(self.last(0.3), hz) if len(self.parts) > 60 else 0.0

    def quiet(self, seconds=0.5):
        """Only sound that was recorded can be quiet."""
        rows = self.last(seconds)
        return len(rows) >= int(seconds * 48000) and max(map(abs, rows)) < 0.001

    def onset(self, since):
        return next((now for now, p in self.parts if now >= since and max(map(abs, p)) > 1500), None)

    def dropouts(self, start, end):
        """Tenths of a second, of a steady tone, that are not at the level of the others."""
        rows = [v / 32768 for now, p in self.parts if start <= now <= end for v in p]
        levels = [loud(rows[i:i + 4800]) for i in range(0, len(rows) - 4800, 4800)]
        usual = sorted(levels)[len(levels) // 2]
        return usual, sum(abs(v - usual) > usual * 0.05 for v in levels), len(levels)

    def close(self):
        self.on = False
        self.child.kill()
        self.child.wait()


class Browsing:
    """Somebody with a viewer's key and the listening page in a Chromium with a loudspeaker of its own."""
    def __init__(self, studio, held):
        self.ear = Loudspeaker("fm_page")
        held.append(self.ear.close)
        os.environ["PULSE_SINK"] = "fm_page"
        # As for a visitor: sound only after a press.
        self.browser = web_cdp.Browser("listener", studio.ca)
        del os.environ["PULSE_SINK"]
        held.append(self.browser.close)
        self.page = self.browser.page(self.browser.context())
        self.page.sign_in("https://%s:%d/listen" % (HOST, studio.web), studio.keys["VIEWER"])

    def says(self):
        return self.page.run("[document.getElementById('listen').dataset.link,document.getElementById('say').textContent,"
                             "[...document.getElementById('channel').options].map(o=>o.textContent).join('|')]")


def http_link(studio):
    import http.client
    context = ssl.create_default_context(cafile=studio.ca)
    context.check_hostname = False
    return http.client.HTTPSConnection("127.0.0.1", studio.web, timeout=10, context=context)


def hears(guest, seconds=2.4):
    """The strongest each tone was for this guest: a voice here is on for 0.6 s of every second."""
    best = {name: 0.0 for name in TONES}
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        for name, level in zip(TONES, guest.page.run("__tones(%s)" % json.dumps(list(TONES.values())))):
            best[name] = max(best[name], level)
        time.sleep(0.04)
    return best


def only(guest, who, name):
    """Within a second or two exactly these are heard. A word that begins inside the window spreads a little, so 34 dB below the loudest is nobody."""
    got = None

    def right():
        nonlocal got
        got = hears(guest, 1.3)
        return all((level > 0.02) == (one in who) and (one in who or level < max(0.002, max(got.values()) / 50)) for one, level in got.items())
    try:
        wait(name, 10, right, 0.05)
        good = True
    except Failed:
        good = False
    check(name, good, ", ".join("%s %.4f" % row for row in got.items()))


def lag(talker, hearer):
    """Milliseconds from one guest's microphone to another guest's ear, over eight seconds of talk."""
    time.sleep(8.5)
    grid = {}
    for guest, side in ((talker, "__out"), (hearer, "__in")):
        rows = guest.page.run(side + ".log")[-1600:]
        top = max(level for _, level in rows)
        grid[side] = [(t, level > top * 0.25) for t, level in rows]
    def rises(rows):
        out, quiet = [], 0
        for t, loud in rows:
            if loud and quiet >= 40:
                out.append(t)
            quiet = 0 if loud else quiet + 1
        return out
    outs, ins = rises(grid["__out"]), rises(grid["__in"])
    # The voice begins once a second, so a delay below a second is not mistaken.
    found = sorted(min(b - a for b in ins if b >= a) for a in outs if any(b >= a for b in ins))
    return found[:-1] if len(found) > 3 else found


def show(held):
    studio = Crew("crew", [5, 6, 7], extra=["--record-track", "Return=output:2", "--record-track-codec", "pcm"])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    guests = []
    for name, hz, number in (("Ana", ANA, 5), ("Bo", BO, 6), ("Cy", CY, 7)):
        path = "%s/%s.wav" % (WORK, name)
        voice(path, hz)
        browser = Chromium(name.lower(), studio.ca, None, path)
        held.append(browser.close)
        g = Guest(studio, browser, name, camera=False)
        g.enter(number, share=("mic",))
        wait(name + " is over WebRTC", 15, lambda: g.look()["state"] == "connected", 0.2)
        # "Connected" is the studio's word. The page puts its track on the sender by itself, and may be a moment later.
        sends = lambda: g.page.run("__peers.at(-1).getSenders().some(r=>r.track&&r.track.kind==='audio')")
        since = time.monotonic()
        try:
            wait(name + "'s microphone is on the connection", 10, sends, 0.05)
        except Failed as e:
            raise Failed("%s: %s" % (e, g.told())) from None
        if time.monotonic() - since > 0.2:
            print("  info %s's microphone came %.0f ms after the connection" % (name, (time.monotonic() - since) * 1000), flush=True)
        g.page.run(EARS)
        guests.append(g)
    ana, bo, cy = guests

    ic = lambda *words: studio.cli("intercom", *words)
    ic("set", 1, "name=Cameras", "page=on")
    ic("hear", 1, 5)
    ic("hear", 1, 6)
    ic("set", 2, "name=Private")
    listener, private = Listener(studio, 1), Listener(studio, 2)
    status, body = listener.get("/api/monitor/intercom")
    check("a page is told of the marked channel only", status == 200 and json.loads(body)["channels"] == [{"channel": 1, "name": "Cameras"}], body[:200])
    check("another channel does not exist for a page", private.get("/api/monitor/intercom?channel=2")[0] == 404)
    private.head = {}
    check("and nothing does without a key", private.get("/api/monitor/intercom")[0] == 401 and private.get("/api/monitor/intercom?channel=1")[0] == 401)
    listener.start()
    reader = Browsing(studio, held)
    check("the listening page offers the marked channel only", reader.says() == ["off", "", "1 \u00b7 Cameras"], reader.says())
    ic("talk", 1, 5)
    wait("Ana talks", 5, lambda: listener.level(ANA) > 0.02, 0.05)
    time.sleep(1)
    wait("its loudspeaker is recorded", 10, lambda: len(reader.ear.parts) >= 100, 0.05)
    time.sleep(1)
    check("the page is silent until somebody presses Listen", reader.ear.quiet(1))
    reader.page.press("#start")
    wait("then Ana is heard from its loudspeaker", 5, lambda: reader.ear.level(ANA) > 0.02, 0.05)
    ic("end", 1, 5)
    wait("and no longer when her key goes up", 3, reader.ear.quiet, 0.05)

    for g in guests:
        only(g, (), "nobody talks: %s hears nothing" % g.name)
    ic("talk", 1, 5)
    only(bo, ("Ana",), "Ana talks: Bo, on the channel, hears her")
    only(ana, (), "Ana does not hear herself")
    only(cy, (), "Cy, not on the channel, hears nothing")
    wait("the page hears Ana", 5, lambda: listener.level(ANA) > 0.02, 0.05)
    late = lag(ana, bo)
    check("the talk is late by less than 500 ms", late and late[len(late) // 2] < 500, "microphone to ear, median %.0f ms, %.0f to %.0f ms in %d words" % (late[len(late) // 2], late[0], late[-1], len(late)) if late else "no words")
    ic("talk", 1, 6)
    only(ana, ("Bo",), "both talk: Ana hears Bo only")
    only(bo, ("Ana",), "both talk: Bo hears Ana only")
    ic("hear", 1, 6, "muted")
    only(bo, (), "a muted member hears nothing")
    ic("hear", 1, 6)

    # A camera's return feed: Output 2 carries the channel, without the camera operator's own voice.
    studio.cli("intercom", "set", 1, "output=2", "listener=5")
    time.sleep(1)
    both = now()
    time.sleep(4)
    both = both, now()
    ic("end", 1, 5)
    ic("end", 1, 6)
    only(bo, (), "the keys go up: Bo hears nothing")
    ic("talk", 1, 5, 2)
    pressed = time.monotonic()
    wait("a key for two seconds opens", 2, lambda: "momentary" in ic("show"), 0.05)
    wait("and goes up by itself", 4, lambda: "talking" not in ic("show"), 0.05)
    held_for = time.monotonic() - pressed
    check("after two seconds", 1.7 < held_for < 2.8, "%.2f s" % held_for)
    time.sleep(1)

    # The operator's microphone. Its samples are known, so levels and delay are exact.
    desk = Operator(studio)
    desk.start()
    time.sleep(1)
    check("an open microphone without a key is heard by nobody", max(map(abs, listener.last(0.5))) < 0.001 and desk.why is None, desk.why or "")
    desk.talk(1, True)
    time.sleep(1)
    since = time.time()
    desk.level = 0.25
    only(ana, ("the operator",), "the operator talks: Ana hears it")
    only(bo, ("the operator",), "and Bo")
    only(cy, (), "and Cy does not")
    came = listener.onset(since)
    check("the page has the operator's voice within 250 ms", came and 0 < came[0] - desk.first < 0.25, "%.0f ms from the microphone's first sample to the page, %s" % ((came[0] - desk.first) * 1000, desk.lateness(since)) if came else "never")
    heard = reader.ear.onset(since)
    check("and it comes out of the listening page's loudspeaker within 400 ms", heard and 0 < heard - desk.first < 0.4, "%.0f ms from the microphone's first sample, %s" % ((heard - desk.first) * 1000, desk.lateness(since)) if heard else "never")
    time.sleep(3)
    usual, holes, parts = reader.ear.dropouts(time.time() - 3, time.time())
    check("at the same level and without holes", abs(20 * math.log10(usual / 0.25)) < 0.3 and holes <= 1, "%.4f for 0.25, %d of %d tenths differ" % (usual, holes, parts))
    since = time.time() - 1
    full, holes = listener.steady()
    check("at its own level", abs(20 * math.log10(full / 0.25)) < 0.1 and holes <= 1, "%.4f for 0.25, %d packets differ, %s" % (full, holes, desk.lateness(since)))
    ic("set", 1, "talk-db=-6")
    time.sleep(1)
    low, holes = listener.steady()
    check("6 dB down when the channel says so", abs(20 * math.log10(low / full) + 6) < 0.1 and holes <= 1, "%.2f dB, %d packets differ, %s" % (20 * math.log10(low / full), holes, desk.lateness(since)))
    alone = now()
    time.sleep(3)
    alone = alone, now()
    check("the page lost no packet", listener.lost == 0 and listener.why is None and len(listener.packets) > 500, "%d packets, %s" % (len(listener.packets), listener.why))

    # The operator goes over to the channel that is not for pages, and is heard there by the guest on it.
    ic("hear", 2, 7)
    desk.talk(1, False)
    desk.talk(2, True)
    only(cy, ("the operator",), "the operator talks on the unmarked channel: Cy, on it, hears it")
    time.sleep(1)
    check("the listening page does not", reader.ear.quiet(1) and reader.says()[0] == "live" and reader.says()[2] == "1 \u00b7 Cameras", reader.says())
    check("nor can it ask for that channel", reader.page.run("fetch('/listen/sound?channel=2&after=0').then(r=>r.status)") == 404)
    desk.talk(2, False)
    ic("unhear", 2, 7)
    desk.talk(1, True)
    wait("back on the marked channel the page hears it again", 4, lambda: reader.ear.level(OPERATOR) > 0.02, 0.05)

    # The mark is taken away while a page listens.
    ic("set", 1, "page=off")
    wait("the listening page falls silent and says why", 4, lambda: reader.ear.quiet(0.3) and reader.says()[0] == "lost" and "No channel" in reader.says()[1], 0.05)
    wait("the page is shut out at once", 1, lambda: listener.status == 404, 0.02)
    ic("set", 1, "page=on")
    wait("and let in again", 1, lambda: listener.status in (200, 204), 0.02)
    wait("the listening page goes on by itself", 6, lambda: reader.ear.level(OPERATOR) > 0.02, 0.05)
    reader.page.press("#start")
    wait("until Stop is pressed", 2, reader.ear.quiet, 0.05)
    reader.page.clean("the listening page", faults=True)
    # A session that is gone holds no key down.
    desk.on = False
    desk.join(3)
    check("the operator's session had no fault", desk.why is None, "%s%s" % (desk.why + "; " if desk.why else "", desk.lateness()))
    desk.s.close()
    wait("the operator's session ends and with it the talk", 4, lambda: max(map(abs, listener.last(0.5))) < 0.001, 0.05)
    listener.on = False
    listener.join(3)

    ended = now()
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    for g in guests:
        g.page.clean(g.name + "'s page", faults=True)
    held.remove(studio.stop)
    studio.stop()

    early = began - asked
    heard = lambda track, start, end, hz: max(tone(piece, hz) for piece in pieces(track, start + early, end + early))
    program, back = track(whole_film(studio.record), 0), track(studio.record, 1)
    air = {name: heard(program, 0, ended - early - 1, hz) for name, hz in TONES.items()}
    check("nothing of all this was on air", max(air.values()) < 0.0001, "%.6f at most in %.0f s of Program" % (max(air.values()), len(program) / 48000))
    bo_level, ana_level = heard(back, *both, BO), heard(back, *both, ANA)
    check("the return feed has Bo and not its own operator, Ana", bo_level > 0.02 and ana_level < bo_level / 100, "%.4f against %.6f" % (bo_level, ana_level))
    level = min(loud(piece) for piece in pieces(back, alone[0] + early, alone[1]))
    check("and the operator at the level of the channel", abs(20 * math.log10(level / 0.25) + 6) < 0.2, "%.2f dB" % (20 * math.log10(level / 0.25)))
    return "intercom"


def track(path, n):
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:a:%d" % n, "-af", "pan=mono|c0=c0", "-f", "f32le", "-ar", "48000", "-"], capture_output=True, check=True).stdout
    return struct.unpack("<%df" % (len(raw) // 4), raw)


def pieces(samples, start, end):
    # Fifths of a second, a good second apart from each other in long stretches.
    step = 9600 if end - start < 12 else 50400
    for at in range(max(0, int(start * 48000)), min(int(end * 48000), len(samples)) - 9600, step):
        yield samples[at:at + 9600]


if __name__ == "__main__":
    held = []
    try:
        show(held)
        print("PASS intercom: %d checks" % web_cdp.CHECKS[0], flush=True)
    except (Failed, OSError, subprocess.SubprocessError) as e:
        print("FAIL %s" % str(e)[:3000], flush=True)
        sys.exit(1)
    finally:
        for close in reversed(held):
            try:
                close()
            except Exception as e:
                print("  NOTE closing: %r" % e, flush=True)
