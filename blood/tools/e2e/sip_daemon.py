"""Telephones in the real show: baresip and linphonec call freemixd, are answered, are heard on Program and hear it. See sip_daemon.sh."""
import http.client, math, random, socket, ssl, sys
from program_film import whole_film
sys.argv, wanted = sys.argv[:1], sys.argv[1:]
import sip_lib as S
from sip_lib import Baresip, Kamailio, Link, Linphone, db, level, pitch, steady, until
from rtc_lib import *


ANA, BO = 700, 1100
web_check = check


def check(name, good, detail=""):
    """The detail only when it went wrong."""
    web_check(name, good, "" if good else repr(detail)[:900])

held = []


def keep(p):
    held.append(p.kill)
    return p


class Desk(Studio):
    """A daemon that takes calls."""
    def __init__(self, name, *more, at="127.0.0.1", secret=None, inputs=(5, 6), rtc=None, web="127.0.0.1", tls=None, gain=0, rules=()):
        """`gain` is the fader of every guest, in thousandths of a dB."""
        self.gain = gain
        self.sip = "%s:%d" % (at, S.free_port(36 if "--sip-video" in more else 20))
        self.more = {"FREEMIX_SIP_PASSWORD": secret} if secret else {}
        try:
            super().__init__(name, list(inputs), rules=rules, extra=["--sip-listen", self.sip, *more], rtc=rtc, web=web, tls=tls)
        except Exception:
            # Why it does not start is lost otherwise.
            child = getattr(self, "child", None)
            print("info the daemon: %s" % (child and (child.poll(), *(open("/proc/%d/%s" % (child.pid, f)).read()[:300] for f in ("wchan", "syscall", "status") if child.poll() is None))), flush=True)
            raise
        held.append(self.stop)
        self.cli("guest", "open", role="ADMIN")
        self.link = None
        self.run_log = self.agent("show.get", {})[1]["log"]

    def shape(self, p):
        super().shape(p)
        for strip in p["input_audio_strips"]:
            if self.gain and strip["input"]["value"] in self.inputs:
                strip["state"]["gain"] = self.gain

    @property
    def env(self):
        return self.plain

    @env.setter
    def env(self, plain):
        self.plain = dict(plain, **self.more)

    def calls(self, *words):
        return json.loads(self.cli("sip", *(words or ("list",)), "--json"))

    def call(self, name, fits=lambda c: True, seconds=10):
        """Waits for the call with this name that fits."""
        try:
            return until("a call of %s" % name, seconds, lambda: next((c for c in self.calls()["calls"] if name in c["name"] + c["number"] and fits(c)), None))
        except (Failed, S.Failed) as why:
            raise Failed("%s; the daemon has %s" % (why, json.dumps(self.calls()["calls"])[-1200:]))

    def gone(self, call, seconds=10):
        until("the end of call %d" % call, seconds, lambda: not any(c["call"] == call for c in self.calls()["calls"]))
        return next(e["detail"] for e in reversed(self.calls()["events"]) if e["event"] == "ended" and e["call"] == call)

    def agent(self, method, values, *more):
        if "retryKey" in values:
            values = dict({"project": str(deep(self.seen, "project")), "log": self.run_log}, **values)
        done = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % self.control, *more], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=40, env=dict(self.env, FREEMIX_CONTROL_TOKEN=self.keys["OPERATOR"]))
        return done.returncode, json.loads(done.stdout) if done.stdout[:1] == "{" else {}, done.stderr

    def frame(self):
        if not self.link:
            self.link = http.client.HTTPSConnection("127.0.0.1", self.web, timeout=5, context=ssl.create_default_context(cafile=self.ca))
        self.link.request("GET", "/api/status", None, {"Authorization": "Bearer " + self.keys["VIEWER"]})
        return json.loads(self.link.getresponse().read())["frame"]

    def begin(self):
        asked = time.monotonic()
        self.cli("record", "start", "--wait")
        self.zero = time.monotonic()
        self.early = self.zero - asked

    def now(self):
        return time.monotonic() - self.zero

    def span(self, seconds):
        """The next seconds of the recording, a moment after what was just done."""
        time.sleep(1.2)
        a = self.now()
        time.sleep(seconds)
        return a, self.now()

    def finish(self):
        """What the recording holds."""
        self.cli("record", "stop", "--wait")
        got = subprocess.run(["ffmpeg", "-v", "error", "-i", whole_film(self.record), "-map", "0:a:0", "-f", "s16le", "-ac", "1", "-ar", "48000", "-"], capture_output=True).stdout
        self.sound = [v / 32768 for (v,) in struct.iter_unpack("<h", got)]

    def heard(self, span, hz):
        part = self.sound[int((span[0] + self.early) * 48000):int((span[1] + self.early) * 48000)]
        f = pitch(part[:48000], 48000, hz)[0]
        return f, steady(part, 48000, f)

    def close(self):
        held.remove(self.stop)
        self.stop()


def right(what, desk, span, hz, off=1.0):
    f, a = desk.heard(span, hz)
    check("%s at the right pitch (%.1f Hz) and level (%.2f dB off)" % (what, f, db(a / 0.25)), abs(f / hz - 1) < 0.006 and abs(db(a / 0.25)) < off, (f, a))


def silent(what, desk, span, hz):
    a = trace(desk.sound[int((span[0] + desk.early) * 48000):int((span[1] + desk.early) * 48000)], 48000, hz)
    check("%s (%.0f dB)" % (what, db(a / 0.25)), db(a / 0.25) < -40, a)


def trace(samples, rate, hz):
    """The strongest amplitude within 1 % of a frequency over the whole span, a short burst included. The span is faded
    in and out (Hann), or two loud voices alone would read as -40 dB of any other tone."""
    samples = samples[::6]  # tones here are below 2 kHz
    n, rate = len(samples), rate / 6
    faded = [v * (1 - math.cos(2 * math.pi * i / n)) for i, v in enumerate(samples)]
    step = rate / n
    return max(level(faded, rate, hz + k * step) for k in range(-int(hz / 100 / step), int(hz / 100 / step) + 1))


def ear(what, samples, rate, wanted, own, back=1):
    """The telephone's own recording, before its last `back` seconds."""
    part = samples[-int(rate * (back + 2)):-int(rate * back)]
    f = pitch(part[:rate], rate, wanted)[0]
    a, echo = steady(part, rate, f), level(part, rate, own)
    check("%s hears the show (%.1f Hz, %.2f dB off) and not itself (%.0f dB)" % (what, f, db(a / 0.25), db(echo / 0.25)), abs(f / wanted - 1) < 0.006 and abs(db(a / 0.25)) < 1.5 and db(echo / 0.25) < -40, (a, echo, len(samples)))


def account(name, codec):
    return '"%s" <sip:%s@127.0.0.1>;regint=0;audio_codecs=%s' % (name, name.lower(), codec)


def calls():
    d = Desk("calls")
    eve = keep(Baresip("eve", account("Eve", "PCMA/8000/1"), 440))
    eve.do("dial", "sip:fmg1_%s@%s" % ("0" * 64, d.sip))
    eve.wait("404", 10, lambda l: "404" in l)
    check("an invitation that is none is turned away and leaves nobody in the lobby", not d.people())
    code = d.invite("Ana")
    ana = keep(Baresip("ana", account("Ana", "PCMA/8000/1"), ANA))
    ana.do("dial", "sip:%s@%s" % (code, d.sip))
    a = d.call("Ana")
    bo = keep(Baresip("bo", account("Bo", "PCMU/8000/1"), BO))
    bo.do("dial", "sip:1234@" + d.sip)
    b = d.call("Bo")
    names = sorted(p["name"] for p in d.people())
    check("who dialled an invitation is that guest, and the other is marked", a["invited"] and not b["invited"] and names == ["Ana (phone)", "Bo (phone, not invited)"], names)
    time.sleep(1)
    check("both ring and nobody is on air", not a["live"] and not b["live"] and not json.loads(d.cli("talk", "--json"))["lines"] and "established" not in " ".join(ana.lines))
    everything = json.dumps(d.calls()) + d.cli("sip") + d.text()
    check("the invitation is in no list and no log", code not in everything and code[5:20] not in everything)
    status, got, why = d.agent("sip.answer", {"call": str(a["call"]), "retryKey": "k1"})
    check("an agent without the grant may not answer", status != 0 and "calls" in why + json.dumps(got), why)
    grant = ["--project", str(deep(d.seen, "project")), "--grant", "calls"]
    status, got, why = d.agent("sip.answer", {"call": str(a["call"]), "input": "5", "retryKey": "k1"}, *grant)
    check("an agent with it answers an invited caller", status == 0 and got.get("call") == str(a["call"]) and not got["repeated"], (got, why))
    status, got, why = d.agent("sip.answer", {"call": str(a["call"]), "input": "5", "retryKey": "k1"}, *grant)
    check("asked again with the same key it is not done twice", status == 0 and got["repeated"], (got, why))
    d.cli("sip", "answer", b["call"], 6)
    for c in (a, b):
        d.call(c["name"], lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
    d.begin()
    both = d.span(4)
    d.cli("sip", "hold", a["call"])
    without = d.span(3)
    check("the list says who is on hold", d.call("Ana")["held"])
    d.cli("sip", "resume", a["call"])
    again = d.span(3)
    muted_guest = next(c for c in d.calls()["calls"] if c["call"] == b["call"])["guest"]
    d.cli("guest", "allow", muted_guest, "chat")
    muted = d.span(3)
    d.cli("guest", "allow", muted_guest, "mic,chat")
    time.sleep(1)
    ana.do("sndcode", "7")
    until("the digit", 5, lambda: any(e["event"] == "digit" and e["detail"] == "7" and e["call"] == a["call"] for e in d.calls()["events"]))
    d.cli("sip", "press", b["call"], "4")
    bo.wait("digit 4", 5, lambda l: re.search(r"(?i)(dtmf|telev|digit).*4", l))
    check("digits go both ways", True)
    time.sleep(3.2)
    d.cli("sip", "hangup", b["call"])
    check("we hang up", d.gone(b["call"]) == "hung_up")
    bo.wait("goodbye", 5, lambda l: "closed" in l or "terminated" in l.lower())
    ana_ear = ana.heard()
    ana.do("hangup")
    check("the caller hangs up", d.gone(a["call"]) == "they_hung_up")
    until("an empty lobby", 5, lambda: not d.people())
    d.finish()
    right("PCMA is on Program", d, both, ANA)
    right("PCMU is on Program", d, both, BO)
    silent("a held caller is not", d, without, ANA)
    right("the other still is", d, without, BO)
    right("and after the hold again", d, again, ANA)
    silent("the producer's mute counts for phones", d, muted, BO)
    ear("baresip (PCMU)", *bo.heard(), ANA, BO)
    ear("baresip (PCMA)", *ana_ear, BO, ANA, back=1.5)
    again = keep(Baresip("ana2", account("Ana", "PCMA/8000/1"), ANA))
    again.do("dial", "sip:%s@%s" % (code, d.sip))
    again.wait("404", 10, lambda l: "404" in l)
    check("the invitation works once", True)
    d.close()


def opus():
    d = Desk("opus")
    ana = keep(Baresip("opus-ana", account("Ana", "opus/48000/2"), ANA, opus=True))
    ana.do("dial", "sip:1@" + d.sip)
    a = d.call("Ana")
    lin = keep(Linphone("opus-lin", BO, "opus"))
    lin.do("call sip:2@" + d.sip)
    b = d.call("Lin")
    d.cli("sip", "answer", a["call"], 5)
    d.cli("sip", "answer", b["call"], 6)
    for name in ("Ana", "Lin"):
        c = d.call(name, lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
        check("%s speaks Opus" % name, c["codec"] == "opus", c)
    time.sleep(2)
    d.begin()
    both = d.span(5)
    lin.do("terminate")
    check("linphonec hangs up", d.gone(b["call"]) == "they_hung_up")
    d.cli("sip", "hangup", a["call"])
    d.gone(a["call"])
    until("no codec left", 10, lambda: not [1 for name, _, _ in d.tree().values() if "libopus" in name] and True)
    d.finish()
    right("baresip's Opus is on Program", d, both, ANA)
    right("linphonec's Opus is on Program", d, both, BO)
    ear("baresip (Opus)", *ana.heard(), BO, ANA, back=1.5)
    ear("linphonec (Opus)", *lin.heard(), ANA, BO)
    d.close()


def dial():
    k = keep(Kamailio("pbx"))
    d = Desk("dial", "--sip-registrar", "100@127.0.0.1:%d,domain=pbx.test" % k.port, secret="wonder")
    until("the registration", 10, lambda: d.calls()["registration"] == "registered")
    b = keep(Baresip("bare-200", "\"Ana\" <sip:200@pbx.test>;outbound=\"sip:127.0.0.1:%d\";auth_user=200;auth_pass=wonder;regint=60;audio_codecs=PCMA/8000/1" % k.port, ANA))
    b.wait("registration", 8, lambda l: "200 OK" in l)
    call = d.calls("dial", "200", "5", "--key", "dial-1")["call"]
    twice = d.calls("dial", "200", "5", "--key", "dial-1")
    check("one call, asked for twice with one key", twice["repeated"] and twice["call"] == call and len(twice["calls"]) == 1, twice)
    d.call("200", lambda c: c["state"] == "ringing_there")
    check("who is called is not in the show while it rings", not d.call("200")["live"])
    b.do("accept")
    d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
    lin = keep(Linphone("lin", BO, "PCMU"))
    other = d.calls("dial", "sip:lin@127.0.0.1:%d" % lin.port, "6")["call"]
    d.call("lin@", lambda c: c["state"] == "ringing_there")
    lin.do("answer")
    d.call("lin@", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
    d.begin()
    both = d.span(4)
    d.cli("sip", "hangup", other)
    check("we end the one we called", d.gone(other) == "hung_up")
    b.do("hangup")
    check("who was called hangs up", d.gone(call) == "they_hung_up")
    d.finish()
    right("a called phone behind the registrar is on Program", d, both, ANA)
    right("one called by address too", d, both, BO)
    ear("baresip behind kamailio", *b.heard(), BO, ANA, back=1.5)
    ear("linphonec, called", *lin.heard(), ANA, BO)
    b.do("dial", "sip:100@pbx.test")
    c = d.call("200", lambda c: c["incoming"])
    d.cli("sip", "answer", c["call"], 5)
    d.call("200", lambda c: c["live"] and c["state"] == "talking")
    b.do("hangup")
    d.gone(c["call"])
    check("a call through the registrar comes in", True)
    until("two renewals", 20, lambda: sum("REGISTERED 100" in l for l in list(k.lines)) >= 3)
    check("the registration is renewed", True)
    for target, want in (("sip:1@192.0.2.9", "permission_denied"), ("no such thing@", "invalid_command")):
        try:
            d.cli("sip", "dial", target)
            check("dialling %s is refused" % target, False)
        except Failed as why:
            check("dialling %s is refused" % target, want in str(why), str(why))
    check("a refused call leaves no seat", not d.people(), d.people())
    shown = d.text() + json.dumps(d.calls()) + d.cli("sip")
    check("the password is in no log and no answer", "wonder" not in shown)
    d.close()
    until("the registration taken back", 5, lambda: any("REGISTERED 100" in l and l.rstrip().endswith("expires 0") for l in list(k.lines)))
    check("it is taken back when the daemon ends", True)


def lossy():
    link = Link(0.05, 30, outer=True)
    held.append(link.close)
    a, b = link.SIDES
    d = Desk("lossy", "--sip-allow", "10.77.0.0/24", at=a[1])
    ana = keep(Baresip("loss-ana", '"Ana" <sip:ana@%s>;regint=0;audio_codecs=PCMU/8000/1' % b[1], ANA, port=5060, at=b[1], inside=b[0]))
    ana.do("dial", "sip:9@" + d.sip)
    c = d.call("Ana", seconds=20)
    d.cli("sip", "answer", c["call"], 5)
    d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done", 20)
    d.begin()
    span = d.span(12)
    row = d.call("Ana")
    ana.kill()
    began = time.monotonic()
    check("a phone that vanishes is gone", d.gone(c["call"], 45) == "lost")
    check("after the silence limit (%.0f s)" % (time.monotonic() - began), time.monotonic() - began < 40)
    until("an empty lobby", 5, lambda: not d.people())
    d.finish()
    part = d.sound[int((span[0] + d.early) * 48000):int((span[1] + d.early) * 48000)]
    n = 960
    good = sum(level(part[i:i + n], 48000, ANA) > 0.25 * 0.7 for i in range(0, len(part) - n, n)) / (len(part) // n)
    print("info lossy link: %.1f%% of %d packets lost; the daemon says %d lost of %d, jitter %d ms" % (100 * link.lost / link.carried, link.carried, row["lost"], row["received"], row["jitter_ms"]), flush=True)
    check("5%% loss and 30 ms of jitter: the tone is on Program in %.1f%% of 20 ms windows" % (100 * good), good > 0.92)
    d.close()
    held.remove(link.close)
    link.close()


def keys():
    """Telephone keys: told once each and in order over a link that doubles and reorders packets, and acting only when an operator allowed it."""
    link = Link(0, 45, outer=True, twice=0.5)
    held.append(link.close)
    a, b = link.SIDES
    rule = lambda n, at, key, shortcut: {"id": n, "input": at, "event": {"KeyPressed": {"key": key}}, "shortcut": shortcut}
    d = Desk("keys", "--sip-allow", "10.77.0.0/24", at=a[1], rules=[rule(1, 5, "1", 8), rule(2, 5, "2", 9), rule(3, 6, "1", 8)])
    pressed = lambda c: "".join(e["detail"] for e in d.calls()["events"] if e["event"] == "digit" and e["call"] == c["call"])

    def press(phone, call, digits):
        """One after the other, as a person does. Returns once the daemon has told of all of them."""
        before = pressed(call)
        for digit in digits:
            phone.do("sndcode", digit)
            time.sleep(0.35)
        until("the keys " + digits, 6, lambda: len(pressed(call)) >= len(before) + len(digits))
        time.sleep(0.8)
        check("the keys %s are told once each and in order" % digits, pressed(call) == before + digits, pressed(call))

    talks = lambda name: d.call(name, lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done", 20)
    ana = keep(Baresip("keys-ana", '"Ana" <sip:ana@%s>;regint=0;audio_codecs=PCMU/8000/1' % b[1], ANA, port=5060, at=b[1], inside=b[0]))
    ana.do("dial", "sip:%s@%s" % (d.invite("Ana"), d.sip))
    d.cli("sip", "answer", d.call("Ana", seconds=20)["call"], 5)
    a_call = talks("Ana")
    press(ana, a_call, "1234567890*#")
    check("each key is told with the seat", all(e["guest"] == a_call["guest"] for e in d.calls()["events"] if e["event"] == "digit"))
    check("nothing happens before an operator allows it", d.program() == 1 and not a_call["keys"], d.program())
    d.cli("sip", "keys", a_call["call"], "on")
    time.sleep(0.5)
    check("what was pressed before is not made up for", d.program() == 1)
    began = time.monotonic()
    ana.do("sndcode", "1")
    until("input 5 on Program", 5, lambda: d.program() == 5)
    print("info from the key to Program: under %.2f s, asking included" % (time.monotonic() - began), flush=True)
    press(ana, a_call, "2")
    check("key 2 has a rule of its own", d.program() == 1, d.program())
    d.cli("sip", "keys", a_call["call"], "off")
    press(ana, a_call, "1")
    check("and none acts once that is taken back", d.program() == 1, d.program())
    print("info of %d packets on the link %d came twice" % (link.carried, link.doubled), flush=True)

    # Nobody vouches for this one.
    eve = keep(Baresip("keys-eve", account("Eve", "PCMA/8000/1"), BO, port=0, at=b[1], inside=b[0]))
    eve.do("dial", "sip:77@" + d.sip)
    d.cli("sip", "answer", d.call("Eve", seconds=20)["call"], 6)
    e_call = talks("Eve")
    try:
        d.cli("sip", "keys", e_call["call"], "on")
        refused = ""
    except Failed as why:
        refused = str(why)
    check("a caller without an invitation is refused", "permission_denied" in refused, refused)
    status, got, why = d.agent("sip.keys", {"call": str(e_call["call"]), "on": True, "retryKey": "e1"}, "--grant", "calls,automation", "--project", str(deep(d.seen, "project")))
    check("for an agent too", status and "permission_denied" in str(got) + why, (got, why))
    press(eve, e_call, "1")
    check("so the keys do nothing", d.program() == 1, d.program())
    d.cli("sip", "keys", e_call["call"], "anyone")
    press(eve, e_call, "1")
    check("until a person says that anyone may", d.program() == 6, d.program())
    for c in (a_call, e_call):
        d.cli("sip", "hangup", c["call"])
        d.gone(c["call"])

    # Tones in the sound are sound. This one says 1 5 9 # with its voice, as a menu's recording would.
    pairs, say = ((697, 1209), (770, 1336), (852, 1477), (941, 1477)), []
    carl = keep(Baresip("keys-carl", account("Carl", "PCMU/8000/1"), 440, at=b[1], inside=b[0]))
    for low, high in pairs * 30:
        say += [x + y for x, y in zip(S.tone(low, 0.2, 8000), S.tone(high, 0.2, 8000))] + [0.0] * 800
    S.write_wav(carl.folder + "/say.wav", 8000, say)
    carl.do("dial", "sip:%s@%s" % (d.invite("Carl"), d.sip))
    d.cli("sip", "answer", d.call("Carl", seconds=20)["call"], 5)
    c_call = talks("Carl")
    d.cli("sip", "keys", c_call["call"], "on")
    d.begin()
    span = d.span(5)
    d.finish()
    part = d.sound[int((span[0] + d.early) * 48000):int((span[1] + d.early) * 48000)]
    loud = [max(level(part[i:i + 4800], 48000, hz) for i in range(0, len(part) - 4800, 4800)) for hz in (697, 1336, 1477)]
    check("the tones are heard on Program", all(x > 0.1 for x in loud), loud)
    check("and none of them is a key", pressed(c_call) == "" and d.program() == 6, (pressed(c_call), d.program()))

    # A phone that sends its keys with the signalling. linphonec leaves one out when they are pressed within three seconds.
    lin = keep(Linphone("keys-lin", BO, "PCMU", at=b[1], inside=b[0], info=True))
    lin.do("call sip:%s@%s" % (d.invite("Lin"), d.sip))
    d.cli("sip", "answer", d.call("Lin", seconds=20)["call"], 6)
    l_call = talks("Lin")
    for digit in "15*#":
        lin.do(digit)
        time.sleep(3.5)
    check("keys as INFO are told once each and in order", pressed(l_call) == "15*#", (pressed(l_call), d.calls()["events"][-6:], d.calls()["malformed"]))
    check("the studio said nothing of an invitation in its events", "fmg1_" not in json.dumps(d.calls()))
    d.close()
    held.remove(link.close)
    link.close()


def flood():
    d = Desk("flood")
    ana = keep(Baresip("flood-ana", account("Ana", "PCMU/8000/1"), ANA))
    ana.do("dial", "sip:1@" + d.sip)
    c = d.call("Ana")
    d.cli("sip", "answer", c["call"], 5)
    d.call("Ana", lambda c: c["live"] and c["input"] == "done")
    port = int(d.sip.split(":")[1])
    time.sleep(2)
    size = lambda: S.usage(d.child.pid) if hasattr(S, "usage") else (int(re.search(r"VmRSS:\s+(\d+)", open("/proc/%d/status" % d.child.pid).read()).group(1)), len(os.listdir("/proc/%d/fd" % d.child.pid)))
    before = size()
    base = d.frame(), time.monotonic()
    d.begin()
    stop, sent, back = threading.Event(), [0, 0], [0]
    good = ("INVITE sip:9@127.0.0.1 SIP/2.0\r\nVia: SIP/2.0/UDP 127.0.0.1:9;branch=z9hG4bK%d\r\nFrom: \"\xc3\xb1\" <sip:x@127.0.0.1>;tag=%d\r\nTo: <sip:9@127.0.0.1>\r\nCall-ID: f%d\r\nCSeq: 1 INVITE\r\n"
            "Contact: <sip:x@127.0.0.1:9>\r\nContent-Type: application/sdp\r\nContent-Length: %d\r\n\r\n")
    sdp = "v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=audio 9 RTP/AVP 0\r\n"

    def noise(seed):
        r, s = random.Random(seed), socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setblocking(False)
        n = 0
        while not stop.is_set():
            n += 1
            text = bytearray((good % (n, n, seed * 10**7 + n, len(sdp)) + sdp).encode("latin-1"))
            for _ in range(r.randrange(1, 9)):
                at = r.randrange(len(text))
                kind = r.randrange(5)
                if kind == 0: text[at] = r.randrange(256)
                elif kind == 1: del text[at:at + r.randrange(40)]
                elif kind == 2: text[at:at] = b"\r\n " * r.randrange(1, 400)
                elif kind == 3: text[at:at] = bytes(r.randrange(256) for _ in range(r.randrange(60)))
                else: text[at:at] = text[:r.randrange(200)]
                if not text: text = bytearray(b"x")
            try:
                s.sendto(bytes(text[:8000]), ("127.0.0.1", port if n % 4 else port + 2 + n // 4 % 16))
                sent[0] += 1
                sent[1] += min(len(text), 8000)
                while True:
                    back[0] += len(s.recv(9000))
            except (BlockingIOError, ConnectionRefusedError):
                pass
            if n % 20 == 0:
                time.sleep(0.004)

    def streams():
        while not stop.is_set():
            try:
                t = socket.create_connection(("127.0.0.1", port), 1)
                t.sendall(b"INVITE sip:a SIP/2.0\r\nContent-Length: 99999999\r\n\r\n" + b"A" * 9000)
                t.close()
            except OSError:
                pass
            time.sleep(0.01)
    for work in [threading.Thread(target=noise, args=(k,)) for k in (1, 2)] + [threading.Thread(target=streams)]:
        work.daemon = True
        work.start()
    began, last, moved, still, slow = time.monotonic(), d.frame(), time.monotonic(), 0, 0
    first = last
    while time.monotonic() < began + 20:
        asked = time.monotonic()
        now = d.frame()
        slow = max(slow, time.monotonic() - asked)
        if now != last:
            still, last, moved = max(still, time.monotonic() - moved), now, time.monotonic()
        time.sleep(0.02)
    rate = (last - first) / (time.monotonic() - began)
    span = d.now() - 15, d.now() - 1
    stop.set()
    during = size()
    listed = d.calls()
    check("%d bad datagrams (%.1f MB) in 20 s: %.2f frames/s, the frame number stood %.2f s at most, slowest answer %.2f s" % (sent[0], sent[1] / 1e6, rate, still, slow), rate > 24.5 and still < 0.5 and sent[0] > 5000)
    check("what came back is less than what was sent (%.2f)" % (back[0] / sent[1]), back[0] < sent[1])
    check("calls stay bounded (%d, and %d waiting guests), %d malformed counted" % (len(listed["calls"]), len(d.people()), listed["malformed"]), len(listed["calls"]) <= 8 and len(d.people()) <= 5 and listed["malformed"] > 1000)
    for row in listed["calls"]:
        if row["call"] != c["call"]:
            d.cli("sip", "hangup", row["call"])
    d.finish()
    right("the caller was on Program all the while", d, span, ANA)
    until("the noise forgotten", 45, lambda: len(d.calls()["calls"]) == 1)
    after = size()
    check("memory %d -> %d -> %d KiB, files %d -> %d" % (before[0], during[0], after[0], before[-1], after[-1]), after[0] < before[0] + 60 * 1024 and after[-1] <= before[-1] + 3)
    bo = keep(Baresip("flood-bo", account("Bo", "PCMU/8000/1"), BO))
    bo.do("dial", "sip:1@" + d.sip)
    d.call("Bo")
    check("and a new caller gets through", True)
    d.close()


# ------------------------- telephones and browsers -------------------------

EAR = """(()=>{const ctx=new AudioContext(),got=__peers.at(-1).getReceivers().find(r=>r.track.kind==='audio').track;ctx.resume();
const a=ctx.createAnalyser();a.fftSize=8192;a.smoothingTimeConstant=0;ctx.createMediaStreamSource(new MediaStream([got])).connect(a);
const v=new Float32Array(a.frequencyBinCount);globalThis.__ear={};
setInterval(()=>{a.getFloatFrequencyData(v);for(const hz of %s){const i=Math.round(hz*8192/ctx.sampleRate);__ear[hz]=Math.max(__ear[hz]??-200,v[i-1],v[i],v[i+1]);}},40);return ctx.state;})()"""


class Party:
    """People in one show, by telephone and by browser, each with a tone of their own."""
    def __init__(self, desk, browsers, phones, first):
        """The tones of either kind; inputs are counted from `first`."""
        self.desk, self.seats, self.first, self.tones, self.program = desk, [], first, list(browsers) + list(phones), None
        self.codecs = ("PCMU/8000/1", "PCMA/8000/1")

    def browser(self, hz, camera=True):
        name = "Web%d" % hz
        voice("%s/%s.wav" % (WORK, name), hz)
        if camera and not os.path.exists(WORK + "/party.y4m"):
            globals()["camera"](WORK + "/party.y4m", "red", "blue")
        self.program = Chromium(name, self.desk.ca, WORK + "/party.y4m" if camera else None, "%s/%s.wav" % (WORK, name))
        held.append(self.program.close)
        g = Guest(self.desk, self.program, name, camera)
        g.enter(self.first + len(self.seats), ("mic", "cam") if camera else ("mic",))
        wait(name + " is there over WebRTC", 10, lambda: g.look()["state"] == "connected", 0.2)
        self.seats.append({"hz": hz, "guest": g.id, "name": name, "page": g.page, "call": None})
        g.page.run(EAR % json.dumps(self.tones))

    def phone(self, hz):
        d, name = self.desk, "Tel%d" % hz
        p = keep(Baresip(name.lower(), account(name, self.codecs[len(self.seats) % 2]), hz))
        p.do("dial", "sip:%s@%s" % (d.invite(name), d.sip))
        c = d.call(name)
        d.cli("sip", "answer", c["call"], self.first + len(self.seats))
        c = d.call(name, lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
        self.seats.append({"hz": hz, "guest": c["guest"], "name": name, "phone": p, "call": c["call"]})

    def listen(self, seconds=3):
        """What each hears from now on, after a moment: name -> {tone: dB}."""
        time.sleep(1.5)
        for one in self.seats:
            if "page" in one: one["page"].run("globalThis.__ear={}")
            else: one["from"] = len(one["phone"].heard()[0])
        time.sleep(seconds)
        out = {}
        for one in self.seats:
            if "page" in one:
                got = one["page"].run("__ear")
                out[one["name"]] = {hz: got.get(str(hz), -200) for hz in self.tones}
            else:
                samples, rate = one["phone"].heard()
                part = samples[one["from"]:]
                # Half a second, which fits into a browser's 0.6 s of voice. In a short window the start of a loud
                # voice alone puts -42 dB on every other tone, as much as a faint echo would; soft edges and, for the
                # telephones, whose tone never stops, the middle of all windows keep that out. baresip's clock is up
                # to half a percent fast, which over such a time needs a look beside each tone too.
                n = rate // 2
                soft = [1 - math.cos(2 * math.pi * i / n) for i in range(n)]
                steady_ones = [o["hz"] for o in self.seats if "phone" in o]
                rows = {hz: sorted(max(level(cut, rate, hz * (1 + k / 1000)) for k in range(-1, 7)) for cut in
                        ([v * w for v, w in zip(part[i:i + n], soft)] for i in range(0, len(part) - n, rate // 5))) for hz in self.tones}
                out[one["name"]] = {hz: db((row[len(row) // 2] if hz in steady_ones else row[-1]) if row else 0) for hz, row in rows.items()}
        return out

    def judge(self, what, quiet=()):
        """Everybody hears everybody else but not themselves, nor who is in `quiet`."""
        got, wrong = self.listen(), []
        there = [one["hz"] for one in self.seats if one["name"] not in quiet]
        for one in self.seats:
            ear = got[one["name"]]
            wanted = [hz for hz in there if hz != one["hz"]]
            low = min([ear[hz] for hz in wanted] or [0])
            high = max([ear[hz] for hz in self.tones if hz not in wanted] or [-200])
            # The loudest that should not be there against the quietest that should.
            if wanted and low < -36: wrong.append("%s misses somebody" % one["name"])
            if high > low - 24: wrong.append("%s hears what is not for them" % one["name"])
        phones = [round(got[o["name"]][o["hz"]]) for o in self.seats if "phone" in o]
        print("info each telephone's own tone in its ear: %s dB" % phones, flush=True)
        check("%s: %d people, %d of them may speak, and each hears all of those but itself" % (what, len(self.seats), len(there)), not wrong,
              (wrong, {k: {hz: round(v) for hz, v in ear.items()} for k, ear in got.items()}))


def party():
    """Two telephones and two browsers in one show: everybody hears the others, mute and removal count for each seat."""
    d = Desk("party", inputs=range(11, 15), rtc="127.0.0.1")
    p = Party(d, (500, 800), (1250, 2100), 11)
    p.browser(500)
    p.phone(1250)
    p.browser(800)
    p.phone(2100)
    p.judge("two browsers and two telephones")
    for one in p.seats:
        d.cli("guest", "allow", one["guest"], "chat")
        p.judge(one["name"] + " muted", quiet=[one["name"]])
        d.cli("guest", "allow", one["guest"], "mic,camera,chat" if "page" in one else "mic,chat")
    p.judge("nobody muted")
    for name in ("Tel1250", "Web500"):
        one = next(o for o in p.seats if o["name"] == name)
        d.cli("guest", "remove", one["guest"])
        if one["call"]:
            check("removing a telephone ends its call", d.gone(one["call"]) in ("removed", "hung_up"), d.calls()["events"][-3:])
            one["phone"].wait("goodbye", 5, lambda l: "closed" in l or "terminated" in l.lower())
        p.seats.remove(one)
        p.judge(name + " removed")
    check("the lobby has the two others", sorted(o["name"].split(" ")[0] for o in d.people()) == ["Tel2100", "Web800"], d.people())
    d.close()


def eight():
    """Eight at once, telephones and browsers in turn: the frame clock and what each costs."""
    # Turned down, as seven full tones together are beyond full scale: 2 x 1130 - 560 Hz of the distortion is 1700 Hz,
    # and sounds like an echo to the one who says 1700 Hz.
    d = Desk("eight", inputs=range(11, 19), rtc="127.0.0.1", gain=-9000)
    webs, phones = (450, 700, 1130, 1700), (560, 830, 1310, 2050)
    p = Party(d, webs, phones, 11)

    def cost(seconds=8):
        before, first, began, last, still, moved = d.tree(), d.frame(), time.monotonic(), None, 0, time.monotonic()
        while time.monotonic() < began + seconds:
            now = d.frame()
            if now != last: still, last, moved = max(still, time.monotonic() - moved), now, time.monotonic()
            time.sleep(0.02)
        took, after = time.monotonic() - began, d.tree()
        own = after[d.child.pid][1] - before[d.child.pid][1]
        below = sum(row[1] - before.get(pid, (0, 0))[1] for pid, row in after.items() if pid != d.child.pid)
        return 100 * own / took, 100 * below / took, len(after) - 1, sum(r[2] for r in after.values()), (last - first) / took, still

    say = lambda what, c: print("info %s: daemon %.0f%% and children %.0f%% of one CPU in %d processes, %.0f MiB, %.2f frames/s, longest still %.2f s" % ((what,) + c), flush=True)
    say("nobody", cost())
    last = None
    for hz in phones:
        p.phone(hz)
        say("%d telephones" % len(p.seats), cost())
    for hz in webs:
        p.browser(hz)
        last = cost()
        say("4 telephones and %d browsers" % (len(p.seats) - 4), last)
    p.judge("eight at once")
    check("the frame clock with eight (%.2f/s, longest still %.2f s)" % last[4:], last[4] > 24.5 and last[5] < 0.5)
    d.close()


STORIES = {"calls": calls, "opus": opus, "dial": dial, "lossy": lossy, "keys": keys, "flood": flood, "party": party, "eight": eight}

if __name__ == "__main__":
    code = 1
    try:
        for name in wanted or [n for n in STORIES if n != "eight"]:
            print("-- " + name, flush=True)
            STORIES[name]()
        code = 0
    except (Failed, S.Failed, OSError, subprocess.SubprocessError, StopIteration) as why:
        print("FAIL sip_daemon: %s: %s" % (type(why).__name__, why), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS sip_daemon: %s" % " ".join(wanted or [n for n in STORIES if n != "eight"]), flush=True)
    sys.exit(code)
