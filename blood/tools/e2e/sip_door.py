"""Who gets through the door of the telephone gateway, and what they may do there. See sip_door.sh."""
import base64, hashlib, ssl, sys
import sip_daemon as D
from sip_daemon import ANA, BO, Desk, account, ear, held, keep, right, silent, wanted
from sip_lib import Baresip, Kamailio, Linphone, until
import sip_lib as S
import rtc_nat as N
from rtc_lib import *

check = D.check
SOUND = "v=0\r\no=- 1 1 IN IP4 %s\r\ns=-\r\nc=IN IP4 %s\r\nt=0 0\r\nm=audio %d %s 0\r\n%s"


class Hand:
    """A telephone made by hand, which does what no telephone does. `via` is udp or an SSL context."""
    count = 0

    def __init__(self, to, at="127.0.0.1", via="udp"):
        self.to, self.at, self.rest, self.got = to, at, b"", []
        if via == "udp":
            self.s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
            self.s.bind((at, 0))
            self.s.connect(to)
        else:
            raw = socket.create_connection(to, 5, source_address=(at, 0))
            self.s = via.wrap_socket(raw, server_hostname=to[0]) if via != "tcp" else raw
        self.way = {"udp": "UDP", "tcp": "TCP"}.get(via, "TLS")
        self.port = self.s.getsockname()[1]
        self.sound = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.sound.bind((at, 0))

    def ask(self, method, call, cseq=1, sdp="", to="", more=""):
        """Sends one request of the call named `call`."""
        self.s.sendall(self.text(method, call, cseq, sdp, to, more))

    def text(self, method, call, cseq=1, sdp="", to="", more=""):
        Hand.count += 1
        where = "%s:%d" % (self.at, self.port)
        kind = "Content-Type: application/sdp\r\n" if sdp else ""
        branch = "z9hG4bK%s-%d-%s" % (call, cseq, method if method != "ACK" else "ack%d" % Hand.count)
        return ("%s sip:9@%s SIP/2.0\r\nVia: SIP/2.0/%s %s;branch=%s;rport\r\nMax-Forwards: 70\r\nFrom: \"%s\" <sip:hand@%s>;tag=t%s\r\nTo: <sip:9@studio>%s\r\nCall-ID: %s\r\nCSeq: %d %s\r\n"
                "Contact: <sip:hand@%s%s>\r\n%s%sContent-Length: %d\r\n\r\n%s" % (method, self.to[0], self.way, where, branch, call, self.at, call, ";tag=" + to if to else "", call, cseq, method,
                                                                                   where, "" if self.way == "UDP" else ";transport=" + self.way.lower(), more, kind, len(sdp), sdp)).encode()

    def offer(self, more="", profile="RTP/AVP", at=None):
        at = at or self.at
        return SOUND % (at, at, self.sound.getsockname()[1], profile, more)

    def hear(self, seconds=0.0):
        """Every answer that came, as (status, text)."""
        end = time.monotonic() + seconds
        out = []
        while True:
            self.s.settimeout(max(0.001, end - time.monotonic()))
            try:
                got = self.s.recv(65536)
            except (TimeoutError, ssl.SSLWantReadError, BlockingIOError):
                return out
            except (ConnectionError, OSError):
                return out
            if not got:
                return out
            self.rest = got if self.way == "UDP" else self.rest + got
            while b"\r\n\r\n" in self.rest:
                head, tail = self.rest.split(b"\r\n\r\n", 1)
                size = int((re.search(rb"(?i)content-length: *(\d+)", head) or [0, b"0"])[1])
                if len(tail) < size:
                    break
                text = (head + b"\r\n\r\n" + tail[:size]).decode("utf-8", "replace")
                self.rest = tail[size:]
                self.got.append(text)
                word = text.split(" ", 2)
                out.append((int(word[1]) if word[0] == "SIP/2.0" else word[0], text))
            if self.way == "UDP":
                self.rest = b""

    def until(self, status, call, seconds=10):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            for got, text in self.hear(0.2):
                if got == status and "Call-ID: %s\r\n" % call in text:
                    return text
        raise Failed("no %s for %s; got %r" % (status, call, [t[:60] for t in self.got[-6:]]))

    def close(self):
        self.s.close()
        self.sound.close()


def tag(text):
    return re.search(r"(?m)^To:.*;tag=([^;\r\n]+)", text)[1]


def door(d):
    return "127.0.0.1", int(d.sip.split(":")[1])


def watch(d, seconds, work):
    """Frames a second and the longest stand while `work` is called over and over."""
    began, last, moved, still = time.monotonic(), d.frame(), time.monotonic(), 0
    first = last
    while time.monotonic() < began + seconds:
        work()
        now = d.frame()
        if now != last:
            still, last, moved = max(still, time.monotonic() - moved), now, time.monotonic()
    return (last - first) / (time.monotonic() - began), still


def steady_clock(what, rate, still):
    check("%s: %.2f frames/s, the frame number stood %.2f s at most" % (what, rate, still), rate > 24.5 and still < 0.5)


def limits():
    """Each limit against a flood, while a caller is on Program."""
    d = Desk("limits")
    ana = keep(Baresip("lim-ana", account("Ana", "PCMU/8000/1"), ANA))
    ana.do("dial", "sip:1@" + d.sip)
    a = d.call("Ana")
    d.cli("sip", "answer", a["call"], 5)
    d.call("Ana", lambda c: c["live"] and c["input"] == "done")
    d.begin()
    time.sleep(1.2)
    start = d.now()

    # One address: calls without end.
    one, n = Hand(door(d), "127.0.0.2"), [0]
    said = {}

    def calls():
        for _ in range(60):
            n[0] += 1
            one.ask("INVITE", "one%d" % n[0], sdp=one.offer())
        for status, _ in one.hear():
            said[status] = said.get(status, 0) + 1
    clock = watch(d, 8, calls)
    rows = [c for c in d.calls()["calls"] if c["name"].startswith("one")]
    check("%d calls from one address in 8 s: %d ring, the answers were %s" % (n[0], len(rows), said), n[0] > 2000 and len(rows) == 3 and said.get(180, 0) >= 3 and said.get(503, 0) < 8 * 60)
    steady_clock("meanwhile", *clock)
    bo = keep(Baresip("lim-bo", account("Bo", "PCMU/8000/1"), BO))
    bo.do("dial", "sip:1@" + d.sip)
    b = d.call("Bo")
    check("another caller rings all the same", b["state"] == "ringing")
    refused = d.calls()["refused"]
    check("what was refused is counted (%d)" % refused, refused > n[0] / 2)
    bo.do("hangup")
    for c in rows:
        d.cli("sip", "hangup", c["call"])
    until("the lines free", 10, lambda: len(d.calls()["calls"]) == 1)

    # Many addresses.
    many = [Hand(door(d), "127.0.1.%d" % k) for k in range(1, 201)]
    for k, hand in enumerate(many):
        hand.ask("INVITE", "many%d" % k, sdp=hand.offer())
    time.sleep(1)
    said = {}
    for hand in many:
        for status, _ in hand.hear():
            said[status] = said.get(status, 0) + 1
    listed = d.calls()["calls"]
    check("200 addresses at once: %d calls in all, the answers were %s" % (len(listed), said), len(listed) <= 8 and len(d.people()) <= 5 and said.get(503, 0) >= 100)
    for c in listed:
        if c["call"] != a["call"]:
            d.cli("sip", "hangup", c["call"])
    for hand in many:
        hand.close()

    # Questions.
    asker, n, back = Hand(door(d), "127.0.0.3"), [0], [0]

    def ask():
        for _ in range(60):
            n[0] += 1
            asker.ask("OPTIONS", "ask%d" % n[0])
        back[0] += len(asker.hear())
    clock = watch(d, 5, ask)
    check("%d questions from one address in 5 s get %d answers" % (n[0], back[0]), n[0] > 1200 and 60 <= back[0] <= 60 + 6 * 50)
    steady_clock("meanwhile", *clock)
    end = d.now()
    d.finish()
    right("the caller was on Program all the while", d, (start, end), ANA)
    other = Hand(door(d), "127.0.0.4")
    other.ask("OPTIONS", "after")
    check("and others are answered", other.until(200, "after"))
    d.close()


def tolls():
    """Nobody but an operator makes the studio dial, and that not without end."""
    d = Desk("tolls")
    trap = Hand(door(d), "127.0.0.5")
    code, answer, why = d.agent("sip.dial", {"target": "sip:9@127.0.0.5:%d" % trap.port, "retryKey": "a"}, "--project", str(deep(d.seen, "project")), "--grant", "calls")
    check("an agent dials nothing without a list of numbers", code != 0 and "permission_denied" in why, (answer, why))
    # Somebody whom we call sends us on; somebody who calls asks us to call another.
    goal = Hand(door(d), "127.0.0.6")
    d.calls("dial", "sip:9@127.0.0.5:%d" % trap.port)
    _, asked = next(row for row in trap.hear(3) if row[0] == "INVITE")
    lines = [l for l in asked.split("\r\n") if re.match("Via|From|Call-ID|CSeq", l)] + [next(l for l in asked.split("\r\n") if l.startswith("To:")) + ";tag=trap"]
    for status in ("302 Moved", "305 Use Proxy"):
        trap.s.sendall(("SIP/2.0 %s\r\n%s\r\nContact: <sip:900@127.0.0.6:%d>\r\nContent-Length: 0\r\n\r\n" % (status, "\r\n".join(lines), goal.port)).encode())
    trap.ask("INVITE", "in", sdp=trap.offer())
    trap.until(180, "in")
    ring = next(c for c in d.calls()["calls"] if c["name"] == "in")
    d.cli("sip", "answer", ring["call"])
    ok = trap.until(200, "in")
    trap.ask("ACK", "in", to=tag(ok))
    trap.ask("REFER", "in", 2, to=tag(ok), more="Refer-To: <sip:900@127.0.0.6:%d>\r\n" % goal.port)
    said = [row for row in trap.hear(1) if row[0] not in ("INVITE", "ACK", "OPTIONS")]
    check("a transfer is refused", any(s in (405, 501) for s, _ in said), said)
    trap.ask("REFER", "out", 1, more="Refer-To: <sip:900@127.0.0.6:%d>\r\n" % goal.port)
    trap.ask("INVITE", "in", 3, sdp=trap.offer().replace("127.0.0.5", "127.0.0.6").replace("m=audio %d" % trap.sound.getsockname()[1], "m=audio %d" % goal.port), to=tag(ok), more="Refer-To: <sip:900@127.0.0.6>\r\n")
    time.sleep(1.5)
    check("nobody was called for them", not [t for t in goal.hear(0.1) if t[0] == "INVITE"] and len([c for c in d.calls()["calls"] if not c["incoming"]]) == 0, d.calls()["calls"])
    # An operator whose keyboard is stuck, or whose account was stolen.
    done, why = 0, ""
    for _ in range(12):
        try:
            made = d.calls("dial", "sip:9@127.0.0.5:%d" % trap.port)
            done += 1
            d.cli("sip", "hangup", made["call"])
            for kind, text in trap.hear(0.05):
                if kind == "INVITE":
                    lines = [l for l in text.split("\r\n") if re.match("Via|From|Call-ID|CSeq", l)] + [next(l for l in text.split("\r\n") if l.startswith("To:")) + ";tag=trap"]
                    trap.s.sendall(("SIP/2.0 486 Busy\r\n%s\r\nContent-Length: 0\r\n\r\n" % "\r\n".join(lines)).encode())
        except Failed as e:
            why = str(e)
    check("%d of 12 calls in a row go out, then: too many" % done, 4 <= done <= 7 and "rate_limited" in why, why)
    d.close()
    d = Desk("list", "--sip-dial", "77*", "--sip-dial", "200")
    for number, good in (("7712", True), ("78", False), ("200", True), ("2001", False)):
        said = d.agent("sip.dial", {"target": "sip:%s@127.0.0.5:%d" % (number, trap.port), "retryKey": "l" + number}, "--project", str(deep(d.seen, "project")), "--grant", "calls")
        check("with a list an agent %s %s" % ("dials" if good else "does not dial", number), (said[0] == 0) == good, said)
        try:
            d.cli("sip", "dial", "sip:%s@127.0.0.5:%d" % (number, trap.port))
            went = True
        except Failed as e:
            went = "permission_denied" not in str(e)
        check("and neither does an operator" if not good else "as an operator does", went == good)
    d.close()


def password():
    """A phone system that takes no password is asked ever less often."""
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.bind(("127.0.0.1", 0))
    s.settimeout(0.5)
    d = Desk("password", "--sip-registrar", "100@127.0.0.1:%d,domain=pbx.test" % s.getsockname()[1], secret="wonder")
    came, began = [], None
    while began is None or time.monotonic() < began + 100:
        try:
            text, at = s.recvfrom(9000)
        except TimeoutError:
            began = began or time.monotonic()
            continue
        if not text.startswith(b"REGISTER"):
            continue
        began = began or time.monotonic()
        came.append(time.monotonic() - began)
        lines = [l for l in text.decode().split("\r\n") if re.match("Via|From|To|Call-ID|CSeq", l)]
        s.sendto(("SIP/2.0 401 Unauthorized\r\n%s\r\nWWW-Authenticate: Digest realm=\"pbx\", nonce=\"%d\", qop=\"auth\"\r\nContent-Length: 0\r\n\r\n" % ("\r\n".join(lines), len(came))).encode(), at)
    rounds = [t for k, t in enumerate(came) if k == 0 or t - came[k - 1] > 5]
    check("100 s of refusals: asked %d times, at %s s" % (len(came), [round(t) for t in rounds]), len(rounds) == 3 and len(came) <= 9 and 28 < rounds[1] < 33 and 86 < rounds[2] < 96, came)
    page = d.calls()
    check("and the operator sees why", page["registration"] == "failed" and page["registration_status"] == 401, page)
    d.close()


def patience():
    """Somebody who puts the studio on hold and leaves does not keep a line for ever."""
    d = Desk("patience")
    hand = Hand(door(d))
    hand.ask("INVITE", "held", sdp=hand.offer())
    hand.until(180, "held")
    row = d.call("held")
    d.cli("sip", "answer", row["call"], 5)
    ok = hand.until(200, "held")
    hand.ask("ACK", "held", to=tag(ok))
    hand.ask("INVITE", "held", 2, sdp=hand.offer("a=inactive\r\n"), to=tag(ok))
    hand.until(200, "held")
    hand.ask("ACK", "held", 2, to=tag(ok))
    d.call("held", lambda c: c["held_there"])
    began, bye = time.monotonic(), None
    while not bye and time.monotonic() < began + 640:
        for kind, text in hand.hear(1):
            if kind == "BYE":
                bye = time.monotonic() - began
            if kind == "OPTIONS":
                lines = [l for l in text.split("\r\n") if re.match("Via|From|To|Call-ID|CSeq", l)]
                hand.s.sendall(("SIP/2.0 200 OK\r\n%s\r\nContent-Length: 0\r\n\r\n" % "\r\n".join(lines)).encode())
    check("a held line is given back after %.0f s" % (bye or 0), bye and 590 < bye < 625)
    check("as lost, and the lobby is empty", d.gone(row["call"]) == "lost" and not d.people())
    d.close()


# ------------------------- routers in between -------------------------

def noise(space, at, to, stop, sent):
    """Sound of a stranger, as loud as it goes, at every sound port."""
    with N.inside(space):
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.bind((at, 0))
    n = 0
    while not stop.is_set():
        n += 1
        for port in range(to[1] + 2, to[1] + 18, 2):
            try:
                s.sendto(struct.pack(">BBHII", 128, 0, n & 65535, n * 160 & 0xffffffff, 77) + b"\x00" * 160, (to[0], port))
                sent[0] += 1
            except OSError:
                pass
        time.sleep(0.005)


def caller():
    """A telephone behind a router that changes its ports, and a stranger who wants its place."""
    held.append(N.clear)
    N.networks(["routerg"])
    N.out_there()
    N.ip("net", "ip", "addr", "add", "198.51.100.66", "dev", "void")
    with N.inside("net"):
        d = Desk("caller", "--sip-allow", "198.51.100.0/24", at=N.TURN)
    ana = keep(Baresip("nat-ana", '"Ana" <sip:ana@10.2.0.2>;regint=0;audio_codecs=PCMU/8000/1', ANA, port=5060, at="10.2.0.2", inside="guest"))
    # Without a word from us, nobody is let in to the telephone.
    stop, sent = threading.Event(), [0]
    thief = threading.Thread(target=noise, args=("net", "198.51.100.66", (N.TURN, int(d.sip.split(":")[1])), stop, sent), daemon=True)
    with N.inside("net"):
        thief.start()
        ana.do("dial", "sip:9@" + d.sip)
        c = d.call("Ana")
        d.cli("sip", "answer", c["call"], 5)
        d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
        d.begin()
        span = d.span(5)
        row = d.call("Ana")
        d.finish()
    stop.set()
    right("a caller behind a router with ports of its own is on Program", d, span, ANA)
    check("%d packets of a stranger moved nothing: %d received, %d lost" % (sent[0], row["received"], row["lost"]), sent[0] > 3000 and row["lost"] < 5)
    with N.inside("net"):
        # Input 1 is silent; what the telephone hears is what it is sent.
        rate = row["sent"] / max(1, row["age_ms"] / 1000)
        check("and the telephone gets its sound (%.0f packets a second sent)" % rate, len(ana.heard()[0]) > 8000 * 5, len(ana.heard()[0]))
        ana.do("hangup")
        d.gone(c["call"])
        d.close()
    N.clear()


def studio():
    """The studio behind a router, with a phone system out in the net."""
    held.append(N.clear)
    N.networks([])
    N.out_there()
    # A router with little patience: half a minute, as many have.
    for name in ("nf_conntrack_udp_timeout", "nf_conntrack_udp_timeout_stream"):
        N.ip("routers", "sysctl", "-qw", "net.netfilter.%s=30" % name)
    k = keep(Kamailio("nat-pbx", at=N.TURN, inside="net"))
    with N.inside("studio"):
        d = Desk("studio", "--sip-registrar", "100@%s:%d,domain=pbx.test" % (N.TURN, k.port), at="10.1.0.2", secret="wonder")
        until("the registration", 10, lambda: d.calls()["registration"] == "registered")
    b = keep(Baresip("nat-200", "\"Ana\" <sip:200@pbx.test>;outbound=\"sip:%s:%d\";auth_user=200;auth_pass=wonder;regint=60;audio_codecs=PCMA/8000/1" % (N.TURN, k.port), ANA, port=6060, at=N.TURN, inside="net"))
    b.wait("registration", 8, lambda l: "200 OK" in l)
    with N.inside("studio"):
        call = d.calls("dial", "200", "5")["call"]
        d.call("200", lambda c: c["state"] == "ringing_there")
        b.do("accept")
        d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
        d.begin()
        span = d.span(4)
        d.finish()
        d.cli("sip", "hangup", call)
        d.gone(call)
    right("a telephone out in the net, called from behind the router, is on Program", d, span, ANA)
    print("info the studio is quiet for 75 s", flush=True)
    time.sleep(75)
    b.do("dial", "sip:100@pbx.test")
    with N.inside("studio"):
        c = d.call("200", lambda c: c["incoming"])
        d.cli("sip", "answer", c["call"], 5)
        d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["received"] > 20)
        check("and after a long quiet its call still comes in through the router", True)
        b.do("hangup")
        d.gone(c["call"])
        d.close()
    N.clear()


# ------------------------- encrypted calls -------------------------

class Lab:
    """An authority and certificates from it."""
    def __init__(self, name):
        self.home = S.folder(name)
        self.ca = self.home + "/ca.pem"
        self.run("req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", self.home + "/ca.key", "-out", self.ca, "-days", "30", "-subj", "/CN=Lab %s" % name,
                 "-addext", "basicConstraints=critical,CA:TRUE", "-addext", "keyUsage=critical,keyCertSign,cRLSign")

    def run(self, *words):
        subprocess.run(["openssl", *words], check=True, capture_output=True)

    def make(self, name, names, days=20):
        """(certificate chain, key)"""
        base = "%s/%s" % (self.home, name)
        with open(base + ".ext", "w") as f:
            f.write("subjectAltName=%s\nbasicConstraints=critical,CA:FALSE\nkeyUsage=critical,digitalSignature\nextendedKeyUsage=serverAuth,clientAuth\n" % names)
        self.run("req", "-new", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", base + ".key", "-out", base + ".csr", "-subj", "/CN=" + name)
        self.run("x509", "-req", "-in", base + ".csr", "-CA", self.ca, "-CAkey", self.home + "/ca.key", "-CAcreateserial", "-days", str(days), "-extfile", base + ".ext", "-out", base + ".pem")
        os.chmod(base + ".key", 0o600)
        return base + ".pem", base + ".key"


class Tap:
    """Everything that crosses the loopback at these ports."""
    def __init__(self, ports):
        self.s = socket.socket(socket.AF_PACKET, socket.SOCK_DGRAM, socket.htons(0x0800))
        self.s.bind(("lo", 0))
        self.s.settimeout(0.2)
        self.ports, self.tcp, self.udp, self.open = set(ports), [], [], True
        self.t = threading.Thread(target=self.run, daemon=True)
        self.t.start()

    def run(self):
        while self.open:
            try:
                p = self.s.recv(65536)
            except TimeoutError:
                continue
            at = (p[0] & 15) * 4
            a, b = struct.unpack(">HH", p[at:at + 4])
            if a in self.ports or b in self.ports:
                if p[9] == 17:
                    self.udp.append(p[at + 8:])
                elif p[9] == 6:
                    self.tcp.append(p[at + (p[at + 12] >> 4) * 4:])

    def close(self):
        self.open = False
        self.t.join()
        self.s.close()


def ports(d):
    base = int(d.sip.split(":")[1])
    return range(base + 2, base + 18)


def encrypted():
    """baresip over TLS with SRTP, seen from the wire; keys that nobody finds."""
    port = S.free_port()
    d = Desk("encrypted", "--sip-tls", str(port))
    tap = Tap([port, *ports(d)])
    ana = keep(Baresip("enc-ana", '"Ana" <sip:ana@127.0.0.1;transport=tls>;regint=0;audio_codecs=PCMU/8000/1;mediaenc=srtp-mand', ANA, ca=d.ca))
    ana.do("dial", "sip:9@127.0.0.1:%d;transport=tls" % port)
    c = d.call("Ana")
    d.cli("sip", "answer", c["call"], 5)
    row = d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("the call is shown as encrypted", row["encrypted"] and " encrypted" in d.cli("sip"), row)
    # A plain telephone is still taken, and told apart.
    bo = keep(Baresip("enc-bo", account("Bo", "PCMU/8000/1"), BO))
    bo.do("dial", "sip:9@" + d.sip)
    e = d.call("Bo")
    d.cli("sip", "answer", e["call"], 6)
    plain = d.call("Bo", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("a plain call is not", not plain["encrypted"], plain)
    d.begin()
    span = d.span(5)
    # Keys planted by hand, and those that the studio made for it.
    trust = ssl.create_default_context(cafile=d.ca)
    planted = base64.b64encode(b"planted-key-of-30-bytes-exact!").decode()
    hand = Hand(("127.0.0.1", port), via=trust)
    hand.ask("INVITE", "planted", sdp=hand.offer("a=crypto:4 AES_CM_128_HMAC_SHA1_80 inline:%s\r\n" % planted, "RTP/SAVP"))
    hand.until(180, "planted")
    h = d.call("planted")
    d.cli("sip", "answer", h["call"])
    ok = hand.until(200, "planted")
    ours = re.search(r"a=crypto:4 AES_CM_128_HMAC_SHA1_80 inline:(\S+)", ok)[1]
    hand.ask("ACK", "planted", to=tag(ok))
    # Plain sound to an encrypted call, from the right place.
    before = d.call("planted")["received"]
    there = "127.0.0.1", int(re.search(r"m=audio (\d+)", ok)[1])
    for n in range(100):
        hand.sound.sendto(struct.pack(">BBHII", 128, 0, n, n * 160, 5) + b"\x00" * 160, there)
    time.sleep(0.5)
    check("plain sound in an encrypted call counts for nothing", d.call("planted")["received"] == before == 0)
    shown = d.cli("sip") + json.dumps(d.calls())
    subprocess.run([BIN + "/freemix-cli", "support-bundle", WORK + "/bundle", "--control", "127.0.0.1:%d" % d.control, "--project", d.bundle], check=True, capture_output=True, timeout=60,
                   env=dict(d.env, FREEMIX_CONTROL_TOKEN=d.keys["ADMIN"]))
    d.finish()
    right("the encrypted caller is on Program", d, span, ANA)
    right("next to the plain one", d, span, BO)
    ear("baresip over TLS", *ana.heard(), BO, ANA)
    ana.do("hangup")
    d.gone(c["call"])
    d.close()
    tap.close()
    wire = b"".join(tap.tcp)
    check("nothing of the signalling is readable on the wire (%d bytes)" % len(wire), len(wire) > 3000 and not any(w in wire for w in (b"INVITE", b"crypto", b"SIP/2.0", planted.encode(), ours.encode())))
    # Sound of baresip: 160 bytes and 10 of proof, all values in it; the plain one's has few.
    kinds = {size: set().union(*(p[12:] for p in tap.udp if len(p) == size)) for size in (172, 182)}
    check("nor is its sound: %d different bytes, %d in the plain call" % (len(kinds[182]), len(kinds[172])), len(kinds[182]) > 250 and 0 < len(kinds[172]) < 200)
    # Everything that the daemon wrote or told, in every shape a key could have.
    looks = []
    for key in (planted, ours):
        raw = base64.b64decode(key)
        looks += [key.encode().rstrip(b"="), raw[:16], raw[:16].hex().encode(), raw[:16].hex().upper().encode(), base64.urlsafe_b64encode(raw)[:30], b", ".join(str(b).encode() for b in raw[:8])]
    places, read = [d.bundle, d.state, d.log.name, WORK + "/bundle"], 0
    found = [k for k in looks if k in shown.encode()]
    for place in places:
        files = [place] if os.path.isfile(place) else [os.path.join(a, f) for a, _, fs in os.walk(place) for f in fs]
        check("%s was written" % os.path.basename(place), files)
        for f in files:
            with open(f, "rb") as g:
                text = g.read()
            read += len(text)
            found += [(f, k) for k in looks if k in text]
    check("the keys are in no log, answer, journal, project or support bundle (%d bytes read)" % read, not found and read > 10000, found)
    hand.close()


class Shaker:
    """The DTLS side of a telephone: openssl with a certificate of its own, whose fingerprint may be told wrong."""
    def __init__(self, name):
        self.base = S.folder(name) + "/phone"
        subprocess.run(["openssl", "req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-keyout", self.base + ".key", "-out", self.base + ".pem", "-days", "3", "-subj", "/CN=phone"], check=True, capture_output=True)
        self.print = subprocess.run(["openssl", "x509", "-in", self.base + ".pem", "-noout", "-fingerprint", "-sha256"], check=True, capture_output=True, text=True).stdout.strip().split("=")[1]

    def shake(self, port, to):
        """What openssl says of a handshake from `port`."""
        p = subprocess.Popen(["openssl", "s_client", "-dtls1_2", "-connect", "%s:%d" % to, "-bind", "127.0.0.1:%d" % port, "-cert", self.base + ".pem", "-key", self.base + ".key",
                              "-use_srtp", "SRTP_AES128_CM_SHA1_80"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
        time.sleep(3)
        p.kill()
        return p.communicate()[0]


def dtls():
    """Keys from DTLS: baresip calls and is called, over TLS and without; a telephone with a certificate that it did not promise."""
    port = S.free_port()
    d = Desk("dtls", "--sip-tls", str(port))
    tap = Tap([port, *ports(d)])
    row = '"%s" <sip:%s@127.0.0.1%s>;regint=0;audio_codecs=PCMU/8000/1;mediaenc=dtls_srtp'
    ana = keep(Baresip("dtls-ana", row % ("Ana", "ana", ";transport=tls"), ANA, ca=d.ca, dtls="own", mute=True))
    ana.do("dial", "sip:9@127.0.0.1:%d;transport=tls" % port)
    c = d.call("Ana")
    d.cli("sip", "answer", c["call"], 5)
    began = time.monotonic()
    got = d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("baresip calls with DTLS: encrypted, and heard %.1f s after the answer" % (time.monotonic() - began), got["encrypted"], got)
    # Without TLS the handshake protects from whoever listens, not from whoever changes the signalling.
    bo = keep(Baresip("dtls-bo", row % ("Bo", "bo", ""), BO, ca=d.ca, dtls="mux", mute=True))
    bo.do("dial", "sip:9@" + d.sip)
    e = d.call("Bo")
    d.cli("sip", "answer", e["call"], 6)
    got = d.call("Bo", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("without TLS it is not called encrypted", not got["encrypted"], got)
    d.begin()
    span = d.span(4)
    d.cli("sip", "hold", c["call"])
    time.sleep(2)
    d.cli("sip", "resume", c["call"])
    time.sleep(1.5)
    again = d.span(3)
    d.finish()
    for what, hz in (("Ana", ANA), ("Bo", BO)):
        (f, a), (g, b) = d.heard(span, hz), d.heard(again, hz)
        check("%s is on Program (%.1f Hz), and after a hold just as loud (%.2f dB off)" % (what, f, S.db(b / a)), abs(f / hz - 1) < 0.006 and abs(g / hz - 1) < 0.006 and a > 0.1 and abs(S.db(b / a)) < 1, (f, a, g, b))
    check("and still encrypted", d.call("Ana")["encrypted"])
    ana.do("hangup")
    bo.do("hangup")
    d.gone(c["call"])
    d.gone(e["call"])
    tap.close()
    sound = [p for p in tap.udp if len(p) > 100 and p[0] == 128]
    kinds = set().union(*(p[12:] for p in sound))
    check("all sound on the wire is sealed: %d packets, none of 172 bytes, %d different bytes" % (len(sound), len(kinds)), len(sound) > 500 and len(kinds) > 250 and not any(len(p) == 172 for p in sound))
    # Certificates by hand.
    trust = ssl.create_default_context(cafile=d.ca)
    for name, true in (("honest", True), ("liar", False)):
        phone, hand = Shaker("dtls-" + name), Hand(("127.0.0.1", port), via=trust)
        told = phone.print if true else ":".join(reversed(phone.print.split(":")))
        hand.ask("INVITE", name, sdp=hand.offer("a=setup:actpass\r\na=fingerprint:SHA-256 %s\r\n" % told, "UDP/TLS/RTP/SAVP"))
        hand.until(180, name)
        h = d.call(name)
        d.cli("sip", "answer", h["call"])
        ok = hand.until(200, name)
        hand.ask("ACK", name, to=tag(ok))
        there = "127.0.0.1", int(re.search(r"m=audio (\d+) UDP/TLS/RTP/SAVP", ok)[1])
        near = hand.sound.getsockname()[1]
        hand.sound.close()
        text = phone.shake(near, there)
        locked = d.call(name)["encrypted"]
        if true:
            shown = subprocess.run(["openssl", "x509", "-noout", "-fingerprint", "-sha256"], input=text, capture_output=True, text=True).stdout.strip().split("=")[-1]
            check("openssl agrees with the studio, whose certificate is the one it promised", locked and "SRTP_AES128_CM_SHA1_80" in text and shown in ok, (locked, shown, text[-600:]))
        else:
            check("a telephone with another certificate than it promised gets no keys", not locked and "alert" in text.lower(), (locked, text[-600:]))
        d.cli("sip", "hangup", h["call"])
        d.gone(h["call"])
    d.close()


def pbx():
    """Through a phone system over TLS: linphonec speaks an older TLS than the studio, which goes no lower than 1.3."""
    lab, other = Lab("pbx-lab"), Lab("other-lab")
    k = keep(Kamailio("safe-pbx", tls=lab.make("pbx", "DNS:pbx.test,IP:127.0.0.1")))
    where = "100@127.0.0.1:%d,domain=pbx.test,tls,ca=" % k.tls
    wrong = Desk("wrong-ca", "--sip-tls", str(S.free_port()), "--sip-registrar", where + other.ca, secret="wonder")
    tap = Tap([k.tls, k.port])
    time.sleep(35)
    check("a phone system with a certificate of somebody else is not signed in to", wrong.calls()["registration"] != "registered" and not any("REGISTERED 100" in l for l in list(k.lines)))
    wrong.close()
    tap.close()
    check("and is told nothing in clear", not any(w in b"".join(tap.tcp + tap.udp) for w in (b"REGISTER", b"100@")))
    port = S.free_port()
    d = Desk("pbx", "--sip-tls", str(port), "--sip-encrypted", "--sip-registrar", where + lab.ca, secret="wonder")
    until("the registration", 10, lambda: d.calls()["registration"] == "registered")
    b = keep(Baresip("safe-200", "\"Ana\" <sip:200@pbx.test;transport=tls>;outbound=\"sip:127.0.0.1:%d;transport=tls\";auth_user=200;auth_pass=wonder;regint=60;audio_codecs=PCMA/8000/1;mediaenc=srtp-mand" % k.tls, ANA, ca=lab.ca, own=lab.make("phone", "IP:127.0.0.1"), mute=True))
    b.wait("registration", 8, lambda l: "200 OK" in l)
    lin = keep(Linphone("safe-lin", BO, "PCMU", root=lab.ca, more="[proxy_0]\nreg_proxy=<sip:127.0.0.1:%d;transport=tls>\nreg_route=<sip:127.0.0.1:%d;transport=tls;lr>\nreg_identity=sip:300@pbx.test\nreg_expires=60\nreg_sendregister=1\npublish=0\n"
                             "[auth_info_0]\nusername=300\npasswd=wonder\nrealm=pbx.test\n" % (k.tls, k.tls)))
    until("linphonec's registration", 15, lambda: any("REGISTERED 300" in l for l in list(k.lines)))
    one = d.calls("dial", "200", "5")["call"]
    d.call("200", lambda c: c["state"] == "ringing_there")
    b.do("accept")
    row = d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("baresip behind the phone system, called: encrypted", row["encrypted"], row)
    lin.do("call sip:100@pbx.test")
    c = d.call("300", lambda c: c["incoming"], 15)
    d.cli("sip", "answer", c["call"], 6)
    row = d.call("300", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20, 15)
    check("linphonec, calling: encrypted", row["encrypted"], row)
    d.begin()
    span = d.span(5)
    # Agreed anew, on hold and back, with the same keys or new ones.
    d.cli("sip", "hold", one)
    time.sleep(2)
    d.cli("sip", "resume", one)
    again = d.span(3)
    d.finish()
    # baresip has its built-in tone here, which is louder than the files are.
    (f, a), (g, b) = d.heard(span, ANA), d.heard(again, ANA)
    check("baresip is on Program (%.1f Hz), and after a hold just as loud (%.2f dB off)" % (f, S.db(b / a)), abs(f / ANA - 1) < 0.006 and abs(g / ANA - 1) < 0.006 and a > 0.2 and abs(S.db(b / a)) < 1, (f, a, g, b))
    right("linphonec too", d, span, BO)
    lin.do("terminate")
    d.gone(c["call"])
    time.sleep(1)
    samples, rate = lin.heard()
    part = samples[-3 * rate:-rate]
    h, own = D.steady(part, rate, f), D.level(part, rate, BO)
    check("linphonec hears baresip as loud as Program has it (%.2f dB off), and not itself (%.0f dB)" % (S.db(h / a), S.db(own / 0.25)), abs(S.db(h / a)) < 1.5 and S.db(own / 0.25) < -40, (h, a, own, len(samples)))
    d.cli("sip", "hangup", one)
    check("the password is in no log", "wonder" not in d.text())
    d.close()


def pbx_dtls():
    """A telephone behind a phone system that takes nothing but DTLS, in a studio that takes nothing in clear. Both call."""
    lab = Lab("dtls-lab")
    k = keep(Kamailio("dtls-pbx", tls=lab.make("pbx", "DNS:pbx.test,IP:127.0.0.1")))
    d = Desk("pbx_dtls", "--sip-tls", str(S.free_port()), "--sip-encrypted", "--sip-registrar", "100@127.0.0.1:%d,domain=pbx.test,tls,ca=%s" % (k.tls, lab.ca), secret="wonder")
    until("the registration", 10, lambda: d.calls()["registration"] == "registered")
    b = keep(Baresip("dtls-200", "\"Ana\" <sip:200@pbx.test;transport=tls>;outbound=\"sip:127.0.0.1:%d;transport=tls\";auth_user=200;auth_pass=wonder;regint=60;audio_codecs=PCMA/8000/1;mediaenc=dtls_srtp" % k.tls,
                     ANA, ca=lab.ca, own=lab.make("phone", "IP:127.0.0.1"), dtls="own", mute=True))
    b.wait("registration", 8, lambda l: "200 OK" in l)
    call = d.calls("dial", "200", "5")["call"]
    d.call("200", lambda c: c["state"] == "ringing_there")
    b.do("accept")
    row = d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    check("called through the phone system: encrypted", row["encrypted"], row)
    d.begin()
    span = d.span(4)
    d.finish()
    f, a = d.heard(span, ANA)
    check("and on Program (%.1f Hz)" % f, abs(f / ANA - 1) < 0.006 and a > 0.1, (f, a))
    d.cli("sip", "hangup", call)
    d.gone(call)
    time.sleep(1)
    b.do("dial", "sip:100@pbx.test")
    c = d.call("200", lambda c: c["incoming"])
    d.cli("sip", "answer", c["call"], 6)
    row = d.call("200", lambda c: c["live"] and c["state"] == "talking" and c["received"] > 20)
    check("calling through the phone system: encrypted", row["encrypted"], row)
    b.do("hangup")
    d.gone(c["call"])
    d.close()


def only():
    """A studio that takes nothing but encrypted calls."""
    port = S.free_port()
    d = Desk("only", "--sip-tls", str(port), "--sip-encrypted")
    trust = ssl.create_default_context(cafile=d.ca)
    lock = "a=crypto:1 AES_CM_128_HMAC_SHA1_80 inline:%s\r\n" % base64.b64encode(bytes(range(30))).decode()
    for n, (what, via, sdp, want) in enumerate((("a plain call", "udp", {}, 403), ("one over TCP", "tcp", {}, 403), ("keys sent in clear", "udp", {"more": lock, "profile": "RTP/SAVP"}, 403), ("plain sound over TLS", trust, {}, 488),
                                                ("a weaker proof", trust, {"more": lock.replace("_80", "_32"), "profile": "RTP/SAVP"}, 488), ("sound that is not encrypted after all", trust, {"more": lock.replace("\r\n", " UNENCRYPTED_SRTP\r\n"), "profile": "RTP/SAVP"}, 488))):
        hand = Hand(("127.0.0.1", port) if via is trust else door(d), via=via)
        hand.ask("INVITE", "no%d" % n, sdp=hand.offer(**sdp))
        check("%s is refused with %d" % (what, want), hand.until(want, "no%d" % n))
        hand.close()
    bo = keep(Baresip("only-bo", account("Bo", "PCMU/8000/1"), BO))
    bo.do("dial", "sip:9@" + d.sip)
    bo.wait("403", 10, lambda l: "403" in l)
    check("nobody waits and nobody was let in", not d.calls()["calls"] and not d.people())
    ana = keep(Baresip("only-ana", '"Ana" <sip:ana@127.0.0.1;transport=tls>;regint=0;audio_codecs=PCMU/8000/1;mediaenc=srtp-mand', ANA, ca=d.ca))
    ana.do("dial", "sip:9@127.0.0.1:%d;transport=tls" % port)
    c = d.call("Ana")
    d.cli("sip", "answer", c["call"], 5)
    check("an encrypted call is taken", d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["received"] > 20)["encrypted"])
    # Handshakes without end, from one address: it is cut off, and others are served.
    stop, made = threading.Event(), [0, 0]

    def shake():
        while not stop.is_set():
            try:
                with socket.create_connection(("127.0.0.1", port), 1, source_address=("127.0.0.7", 0)) as raw:
                    made[0] += 1
                    trust.wrap_socket(raw, server_hostname="127.0.0.1").close()
                    made[1] += 1
            except OSError:
                time.sleep(0.002)
    workers = [threading.Thread(target=shake, daemon=True) for _ in range(4)]
    for w in workers:
        w.start()
    began = time.monotonic()
    clock = watch(d, 8, lambda: time.sleep(0.02))
    took = time.monotonic() - began
    late = time.monotonic()
    hand = Hand(("127.0.0.1", port), "127.0.0.8", trust)
    hand.ask("OPTIONS", "through")
    hand.until(200, "through")
    late = time.monotonic() - late
    stop.set()
    check("%d connections from one address in %.0f s get %d handshakes; another address is served in %.2f s" % (made[0], took, made[1], late), made[0] > 200 and made[1] <= 8 + took * 1.2 + 2 and late < 3)
    steady_clock("meanwhile", *clock)
    # Many addresses that connect and say nothing, at either port.
    mute = []
    for k in range(60):
        for to in (("127.0.0.1", port), door(d)):
            raw = socket.socket()
            raw.bind(("127.0.2.%d" % (k // 4 + 1), 0))
            raw.connect(to)
            mute.append(raw)
    time.sleep(0.5)
    hand.close()
    late = time.monotonic()
    hand = Hand(("127.0.0.1", port), "127.0.0.9", trust)
    hand.ask("OPTIONS", "past")
    hand.until(200, "past")
    late = time.monotonic() - late
    check("120 connections that say nothing are pushed aside: served in %.2f s" % late, late < 3)
    check("and the call goes on", d.call("Ana")["state"] == "talking")
    d.close()


def renew():
    """A new certificate in the files reaches callers, and calls that are open go on."""
    lab = Lab("web-lab")
    names = "DNS:%s,IP:127.0.0.1" % HOST
    files = lab.make("web", names)
    port = S.free_port()

    class Own(Desk):
        ca = lab.ca
    d = Own("renew", "--sip-tls", str(port), tls=files)
    trust = ssl.create_default_context(cafile=lab.ca)

    def shown():
        time.sleep(1.5)  # one address may not begin more than one a second for long
        with socket.create_connection(("127.0.0.1", port), 3) as raw, trust.wrap_socket(raw, server_hostname="127.0.0.1") as s:
            return hashlib.sha256(s.getpeercert(True)).hexdigest()
    first = shown()
    ana = keep(Baresip("new-ana", '"Ana" <sip:ana@127.0.0.1;transport=tls>;regint=0;audio_codecs=PCMU/8000/1;mediaenc=srtp-mand', ANA, ca=lab.ca))
    ana.do("dial", "sip:9@127.0.0.1:%d;transport=tls" % port)
    c = d.call("Ana")
    d.cli("sip", "answer", c["call"], 5)
    d.call("Ana", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done")
    d.begin()
    a = d.now()
    # A certificate for somebody else first: it must not be taken.
    good = [open(f, "rb").read() for f in lab.make("next", names)]
    bad = [open(f, "rb").read() for f in lab.make("bad", "DNS:elsewhere.test")]

    def put(what):
        for path, text in zip(reversed(files), reversed(what)):
            with open(path + ".new", "wb") as f:
                f.write(text)
            os.chmod(path + ".new", 0o600)
            os.replace(path + ".new", path)
    put(bad)
    time.sleep(13)
    check("a certificate that does not fit is not served", shown() == first)
    put(good)
    second = until("the new certificate", 40, lambda: (lambda now: now != first and now)(shown()))
    check("the replacement is what callers see", second == hashlib.sha256(ssl.PEM_cert_to_DER_cert(good[0].decode())).hexdigest())
    time.sleep(3)
    b = d.now()
    d.finish()
    right("the open call went on", d, (a + 1.2, b), ANA)
    ana.do("hangup")
    check("and still hangs up over its old connection", d.gone(c["call"]) == "they_hung_up")
    d.close()


# ------------------------- calls that change while they last -------------------------

CODECS = {"PCMU": ("0", "", ["-c:a", "pcm_mulaw", "-ar", "8000", "-ac", "1"]), "PCMA": ("8", "", ["-c:a", "pcm_alaw", "-ar", "8000", "-ac", "1"]),
          "opus": ("107", "a=rtpmap:107 opus/48000/2\r\n", ["-c:a", "libopus", "-ar", "48000", "-ac", "2", "-payload_type", "107"])}


class Talker(Hand):
    """A telephone by hand that FFmpeg gives a voice: a tone in a codec, from a port."""
    voice = None

    def sdp(self, codec, way="sendrecv"):
        self.port_of_sound = S.free_port()
        kind, more, _ = CODECS[codec]
        return ("v=0\r\no=- 1 1 IN IP4 {0}\r\ns=-\r\nc=IN IP4 {0}\r\nt=0 0\r\nm=audio {1} RTP/AVP {2}\r\n{3}a={4}\r\n").format(self.at, self.port_of_sound, kind, more, way)

    def say(self, codec, hz, to):
        self.quiet()
        self.voice = subprocess.Popen(["ffmpeg", "-v", "error", "-re", "-f", "lavfi", "-i", "sine=f=%d:r=48000" % hz, "-af", "volume=2" + (",pan=stereo|c0=c0|c1=c0" if codec == "opus" else ""), *CODECS[codec][2], "-f", "rtp",
                                       "rtp://127.0.0.1:%d?localrtpport=%d&localaddr=%s" % (to, self.port_of_sound, self.at)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        held.append(self.quiet)

    def quiet(self):
        if self.voice:
            self.voice.kill()
            self.voice.wait()
            self.voice = None

    def call(self, d, name, codec, hz, place, more=""):
        """Calls, is answered and talks."""
        self.name, self.cseq = name, 1
        self.ask("INVITE", name, sdp=self.sdp(codec), more=more)
        self.until(180, name)
        self.id = d.call(name)["call"]
        d.cli("sip", "answer", self.id, place)
        self.ok = self.until(200, name)
        self.tag = tag(self.ok)
        self.ask("ACK", name, to=self.tag)
        self.there = int(re.search(r"m=audio (\d+)", self.ok)[1])
        self.say(codec, hz, self.there)
        return d.call(name, lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)

    def again(self, sdp, method="INVITE", more=""):
        """Agrees anew, and gives the answer."""
        self.cseq += 1
        self.hear()
        self.ask(method, self.name, self.cseq, sdp, self.tag, more)
        end = time.monotonic() + 5
        while time.monotonic() < end:
            for status, text in self.hear(0.1):
                if status in range(200, 700) and "CSeq: %d %s" % (self.cseq, method) in text:
                    if method == "INVITE":
                        self.ask("ACK", self.name, self.cseq, to=self.tag)
                    return status, text
        raise Failed("no answer to %s %d" % (method, self.cseq))


def holds():
    """Phones that hold the studio: what they send then stays off the air unless an operator wants it."""
    d = Desk("holds")
    t = Talker(door(d))
    t.call(d, "holder", "PCMU", ANA, 5)
    bo = keep(Baresip("holds-bo", account("Bo", "PCMU/8000/1"), BO, mute=True))
    bo.do("dial", "sip:1@" + d.sip)
    e = d.call("Bo")
    d.cli("sip", "answer", e["call"], 6)
    d.call("Bo", lambda c: c["live"] and c["state"] == "talking" and c["input"] == "done" and c["received"] > 20)
    d.begin()
    first = d.span(2)
    music = 440
    check("a phone holds the studio", t.again(t.sdp("PCMU", "sendonly"))[0] == 200)
    t.say("PCMU", music, t.there)
    bo.do("hold")
    row = d.call("holder", lambda c: c["held_there"] and not c["music"])
    d.call("Bo", lambda c: c["held_there"])
    before, heard = row["received"], d.span(3)
    got = d.call("holder")["received"] - before
    check("and goes on sending (%d packets)" % got, got > 100)
    d.cli("sip", "music", t.id, "on")
    check("an operator may want it", d.call("holder")["music"] and " held_there music" in d.cli("sip"))
    wanted = d.span(2)
    d.cli("sip", "music", t.id, "off")
    t.again(t.sdp("PCMU"))
    t.say("PCMU", ANA, t.there)
    bo.do("resume")
    d.call("holder", lambda c: not c["held_there"])
    d.call("Bo", lambda c: not c["held_there"])
    back = d.span(2)
    status, got, why = d.agent("sip.music", {"call": str(t.id), "on": True, "retryKey": "m1"}, "--grant", "calls", "--project", str(deep(d.seen, "project")))
    check("an agent may ask for it too", status == 0 and d.call("holder")["music"], (got, why))
    d.finish()
    right("before the hold the caller", d, first, ANA)
    silent("its music is not on Program", d, heard, music)
    silent("nor is its voice", d, heard, ANA)
    silent("nor what baresip sends on hold", d, heard, BO)
    right("music that is wanted", d, wanted, music)
    right("after the hold the caller", d, back, ANA)
    silent("without the music", d, back, music)
    (f, a), (g, b) = d.heard(first, BO), d.heard(back, BO)
    check("baresip is back as loud as before (%.2f dB off)" % S.db(b / a), abs(f / BO - 1) < 0.006 and abs(g / BO - 1) < 0.006 and abs(S.db(b / a)) < 1, (f, a, g, b))
    d.close()


def moves():
    """Calls that are agreed anew with another codec, port or address, and one that another phone takes over."""
    d = Desk("moves")
    t = Talker(door(d))
    row = t.call(d, "mover", "PCMU", ANA, 5)
    guest = row["guest"]
    d.cli("sip", "keys", t.id, "anyone")
    d.begin()
    spans = [("in PCMU", d.span(2), ANA)]
    for codec, hz, method in (("PCMA", 500, "INVITE"), ("opus", 900, "INVITE"), ("PCMU", 600, "UPDATE")):
        status, text = t.again(t.sdp(codec), method)
        check("%s to %s and another port is agreed" % (method, codec), status == 200 and "m=audio %d RTP/AVP %s" % (t.there, CODECS[codec][0]) in text, text)
        t.say(codec, hz, t.there)
        d.call("mover", lambda c: c["codec"] == codec.lower())
        spans.append(("after a change to %s by %s" % (codec, method), d.span(2), hz))
    check("something that the studio does not know changes nothing", t.again(t.sdp("PCMU").replace("RTP/AVP 0", "RTP/AVP 18"))[0] == 488 and d.call("mover")["codec"] == "pcmu")
    # Carl has the names of the call from the phone that hands it over.
    carl = Talker(door(d), "127.0.0.9")
    which = "%s;to-tag=%s;from-tag=t%s" % (t.name, t.tag, t.name)
    carl.ask("INVITE", "thief", sdp=carl.sdp("PCMU"), more="Replaces: %s\r\n" % which.replace(t.tag, "guessed"))
    carl.until(481, "thief")
    check("whoever does not know the call gets nothing", len(d.calls()["calls"]) == 1 and d.call("mover")["call"] == t.id)
    carl.name = "carl"
    carl.ask("INVITE", "carl", sdp=carl.sdp("PCMA"), more="Require: replaces\r\nReplaces: %s\r\n" % which)
    ok = carl.until(200, "carl")
    carl.ask("ACK", "carl", to=tag(ok))
    carl.say("PCMA", 1500, int(re.search(r"m=audio (\d+)", ok)[1]))
    now = d.call("carl", lambda c: c["state"] == "talking" and c["received"] > 20)
    check("the phone from before is told goodbye", any(kind == "BYE" for kind, _ in t.hear(1)))
    t.quiet()
    check("the call goes on under its number, in its seat, on its input", now["call"] == t.id and now["guest"] == guest and now["live"] and now["input"] == "done" and len(d.calls()["calls"]) == 1, now)
    check("what was allowed to the caller before is not allowed to this one", not now["keys"] and not now["invited"])
    check("and the operator is told", any(e["event"] == "taken_over" and e["call"] == t.id for e in d.calls()["events"]))
    spans.append(("after the transfer the other phone", d.span(2), 1500))
    d.finish()
    for what, span, hz in spans:
        right(what, d, span, hz)
    silent("of the phone from before nothing", d, spans[-1][1], 600)
    carl.ask("BYE", "carl", 2, to=tag(ok))
    check("it ends when the new phone hangs up", d.gone(t.id) == "they_hung_up" and not d.people())
    d.close()


def timers():
    """Sessions with an end (RFC 4028): renewed by whoever has to, and over when nobody does."""
    d = Desk("timers", inputs=(5, 6, 7))
    dead, lively, ours = Talker(door(d)), Talker(door(d), "127.0.0.7"), Talker(door(d), "127.0.0.8")
    dead.ask("INVITE", "short", sdp=dead.sdp("PCMU"), more="Supported: timer\r\nSession-Expires: 20\r\n")
    check("a session of 20 s is refused, with the least there may be", "Min-SE: 90" in dead.until(422, "short"))
    began = time.monotonic()
    theirs = "Supported: timer\r\nRequire: timer\r\nSession-Expires: 90;refresher=uac\r\n"
    for phone, name, place, more in ((dead, "dead", 5, theirs), (lively, "lively", 6, theirs)):
        phone.call(d, name, "PCMU", ANA, place, more)
        check("%s: the studio agrees to the timer" % name, "Session-Expires: 90;refresher=uac" in phone.ok and "Require: timer" in phone.ok)
    ours.call(d, "ours", "PCMU", BO, 7, "Supported: timer\r\nSession-Expires: 90;refresher=uas\r\n")
    over, asked, renewed = None, None, 0

    def serve(phone):
        nonlocal over, asked
        for kind, text in phone.hear():
            if kind in ("INVITE", "OPTIONS"):
                lines = [l for l in text.split("\r\n") if re.match("Via|From|To|Call-ID|CSeq", l)]
                body = phone.sdp("PCMU").replace("m=audio %d" % phone.port_of_sound, "m=audio %d" % phone.first) if kind == "INVITE" else ""
                more = "Contact: <sip:hand@%s:%d>\r\nContent-Type: application/sdp\r\nRequire: timer\r\nSession-Expires: 90;refresher=uac\r\n" % (phone.at, phone.port) if body else ""
                phone.s.sendall(("SIP/2.0 200 OK\r\n%s\r\n%sContent-Length: %d\r\n\r\n%s" % ("\r\n".join(lines), more, len(body), body)).encode())
                if kind == "INVITE" and phone is ours:
                    asked = asked or time.monotonic() - began
            if kind == "BYE" and phone is dead:
                over = over or time.monotonic() - began
    for phone in (dead, lively, ours):
        phone.first = phone.port_of_sound
    while time.monotonic() < began + 80:
        for phone in (dead, lively, ours):
            serve(phone)
        if time.monotonic() > began + 40 * (renewed + 1) and renewed < 1:
            renewed += 1
            status, text = lively.again("", "UPDATE", theirs.replace("Require: timer\r\n", ""))
            check("a renewal by UPDATE is answered", status == 200 and "Session-Expires: 90;refresher=uac" in text and "m=audio" not in text, text)
        time.sleep(0.05)
    names = [c["name"] for c in d.calls()["calls"]]
    check("the phone that did not renew was told goodbye after %.0f s" % (over or 0), over and 58 < over < 66, over)
    check("the one that did is still there, and so is the one that the studio renewed after %.0f s" % (asked or 0), sorted(names) == ["lively", "ours"] and asked and 42 < asked < 52, (names, asked))
    check("the call that ended was lost", d.gone(dead.id) == "lost")
    d.close()


STORIES = {"limits": limits, "tolls": tolls, "caller": caller, "studio": studio, "encrypted": encrypted, "dtls": dtls, "pbx": pbx, "pbx_dtls": pbx_dtls, "only": only, "renew": renew, "holds": holds, "moves": moves, "timers": timers, "password": password, "patience": patience}
QUICK = [n for n in STORIES if n not in ("password", "patience")]

if __name__ == "__main__":
    code = 1
    try:
        for name in wanted or QUICK:
            print("-- " + name, flush=True)
            STORIES[name]()
        code = 0
    except (Failed, S.Failed, OSError, subprocess.SubprocessError, StopIteration, AttributeError, TypeError) as why:
        import traceback
        print("FAIL sip_door: %s: %s\n%s" % (type(why).__name__, why, "".join(traceback.format_tb(why.__traceback__)[-3:])), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS sip_door: %s" % " ".join(wanted or QUICK), flush=True)
    sys.exit(code)
