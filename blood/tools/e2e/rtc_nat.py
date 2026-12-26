"""Guests behind routers. See rtc_nat.sh.

  studio 10.1.0.2 -- [routers 198.51.100.1] --- net --- [routerg 198.51.100.2] -- guest 10.2.0.2
                                        coturn 198.51.100.10

Both routers translate and let nothing in that was not asked for; the studio's forwards the page's
TCP port in every story, for without the page there is no guest."""
import contextlib
import rtc_lib
from rtc_lib import *
from rtc_daemon import RED_BLUE, LOW, SLIDES, devices

OUTSIDE, GUEST_OUTSIDE, MOVED, TURN = "198.51.100.1", "198.51.100.2", "198.51.100.3", "198.51.100.10"
SPACES = ("net", "routers", "routerg", "studio", "guest")
SECRET = "north-by-northwest"
TURN_NAME = "turn.studio.test"


def ip(space, *words):
    done = subprocess.run(["ip", "netns", "exec", space, *words], capture_output=True, text=True)
    if done.returncode:
        raise Failed("%s in %s: %s" % (" ".join(words), space, (done.stderr or done.stdout)[-300:]))


@contextlib.contextmanager
def inside(space):
    """This thread's new sockets and children are in that network. The sockets stay there."""
    back = os.open("/proc/thread-self/ns/net", os.O_RDONLY)
    there = os.open("/run/netns/" + space, os.O_RDONLY)
    os.setns(there, os.CLONE_NEWNET)
    try:
        yield
    finally:
        os.setns(back, os.CLONE_NEWNET)
        os.close(back)
        os.close(there)


def own_names():
    """Names of networks are the machine's: a second script would delete ours while it makes its own. In a mount
    namespace of our own nobody else sees them, and they go with us however we end."""
    os.makedirs("/run/netns", exist_ok=True)
    os.unshare(os.CLONE_NEWNS)
    subprocess.run(["mount", "--make-rprivate", "/"], check=True)
    subprocess.run(["mount", "-t", "tmpfs", "names", "/run/netns"], check=True)


if os.geteuid() == 0:
    own_names()


def clear():
    for space in SPACES:
        subprocess.run(["ip", "netns", "del", space], capture_output=True)


def networks(symmetric):
    clear()
    for space in SPACES:
        subprocess.run(["ip", "netns", "add", space], check=True)
        ip(space, "ip", "link", "set", "lo", "up")
    # Lines from one end to the other, for not every kernel has a bridge.
    ip("net", "sysctl", "-qw", "net.ipv4.ip_forward=1")
    # Out there, packets for somebody's private address vanish; nobody is told that they cannot go.
    ip("net", "ip", "link", "add", "void", "type", "dummy")
    ip("net", "ip", "link", "set", "void", "up")
    for home, router, lan, outside in (("studio", "routers", "10.1.0", OUTSIDE), ("guest", "routerg", "10.2.0", GUEST_OUTSIDE)):
        subprocess.run(["ip", "link", "add", "lan", "netns", router, "type", "veth", "peer", "name", "eth", "netns", home], check=True)
        subprocess.run(["ip", "link", "add", "wan", "netns", router, "type", "veth", "peer", "name", router, "netns", "net"], check=True)
        ip("net", "ip", "addr", "add", TURN, "peer", outside, "dev", router)
        ip("net", "ip", "link", "set", router, "up")
        ip(router, "ip", "addr", "add", outside, "peer", TURN, "dev", "wan")
        ip(router, "ip", "link", "set", "wan", "up")
        ip(router, "ip", "route", "add", "default", "via", TURN)
        for space, dev, address in ((home, "eth", lan + ".2"), (router, "lan", lan + ".1")):
            ip(space, "ip", "addr", "add", address + "/24", "dev", dev)
            ip(space, "ip", "link", "set", dev, "up")
        ip(home, "ip", "route", "add", "default", "via", lan + ".1")
        ip(router, "sysctl", "-qw", "net.ipv4.ip_forward=1")
        ip(router, "iptables", "-P", "FORWARD", "DROP")
        ip(router, "iptables", "-A", "FORWARD", "-m", "state", "--state", "ESTABLISHED,RELATED", "-j", "ACCEPT")
        ip(router, "iptables", "-A", "FORWARD", "-i", "lan", "-j", "ACCEPT")
        # Strangers at the router itself are ignored, not told so.
        ip(router, "iptables", "-A", "INPUT", "-i", "wan", "-p", "udp", "-j", "DROP")
        every = ["--random-fully"] if router in symmetric else []
        ip(router, "iptables", "-t", "nat", "-A", "POSTROUTING", "-o", "wan", "-j", "MASQUERADE", *every)


def out_there():
    ip("net", "ip", "route", "add", "default", "dev", "void")


def forward(kind, port):
    ip("routers", "iptables", "-t", "nat", "-A", "PREROUTING", "-i", "wan", "-p", kind, "--dport", str(port), "-j", "DNAT", "--to", "10.1.0.2")
    ip("routers", "iptables", "-A", "FORWARD", "-i", "wan", "-p", kind, "--dport", str(port), "-j", "ACCEPT")


def no_udp(router):
    ip(router, "iptables", "-I", "FORWARD", "-p", "udp", "-j", "DROP")


def only_https(router):
    """A network that lets out nothing but TCP to port 443."""
    ip(router, "iptables", "-I", "FORWARD", "-i", "lan", "-j", "DROP")
    ip(router, "iptables", "-I", "FORWARD", "-i", "lan", "-p", "tcp", "--dport", "443", "-j", "ACCEPT")


def turn_certificate():
    """An authority of its own and a certificate for the server's name. The guest's browser trusts the authority."""
    at = WORK + "/turn-"
    for words in (["req", "-x509", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-days", "2", "-subj", "/CN=Turn test authority", "-keyout", at + "ca.key", "-out", at + "ca.pem"],
                  ["req", "-newkey", "ec", "-pkeyopt", "ec_paramgen_curve:P-256", "-nodes", "-subj", "/CN=" + TURN_NAME, "-keyout", at + "key.pem", "-out", at + "req.pem"]):
        subprocess.run(["openssl"] + words, check=True, capture_output=True)
    with open(at + "ext", "w") as f:
        f.write("subjectAltName=DNS:" + TURN_NAME)
    subprocess.run(["openssl", "x509", "-req", "-in", at + "req.pem", "-CA", at + "ca.pem", "-CAkey", at + "ca.key", "-CAcreateserial", "-days", "2", "-extfile", at + "ext", "-out", at + "cert.pem"], check=True, capture_output=True)


def coturn(held):
    log = open(WORK + "/turn.log", "w")
    turn_certificate()
    with inside("net"):
        child = subprocess.Popen(["turnserver", "-n", "--listening-ip", TURN, "--relay-ip", TURN, "--listening-port", "3478", "--min-port", "50000", "--max-port", "50200",
                                  "--realm", "studio.test", "--use-auth-secret", "--static-auth-secret", SECRET, "--tls-listening-port", "443", "--cert", WORK + "/turn-cert.pem", "--pkey", WORK + "/turn-key.pem", "--no-dtls", "--no-cli", "--verbose",
                                  "--log-file", "stdout", "--pidfile", WORK + "/turn.pid", "--userdb", WORK + "/turn.db"], stdin=subprocess.DEVNULL, stdout=log, stderr=log)

        def up():
            with contextlib.suppress(OSError), socket.create_connection((TURN, 3478), 1):
                return True
        held.append(lambda: (child.kill(), child.wait()))
        wait("coturn starts", 10, up)


def call(held, name, options, symmetric=(), first=lambda studio: None, relay_only=False, inputs=(5,), shows=None):
    """One guest on Program over a network. (studio, guest, browser)"""
    networks(symmetric)
    held.append(clear)
    out_there()
    coturn(held)
    (eyes, mouth), _ = devices()
    with inside("studio"):
        studio = Studio(name, list(inputs), extra=options, rtc="10.1.0.2", web="10.1.0.2", env={"FREEMIX_GUEST_TURN_SECRET": SECRET})
        held.append(lambda: in_studio(studio.stop))
        forward("tcp", studio.web)
        first(studio)
        studio.cli("guest", "open", role="ADMIN")
        with inside("guest"):
            browser = Chromium("ana", studio.ca, eyes, mouth, shows=shows, studio=OUTSIDE, more=["--host-resolver-rules=MAP %s %s, MAP %s %s, MAP * ~NOTFOUND, EXCLUDE 127.0.0.1, EXCLUDE %s" % (HOST, OUTSIDE, TURN_NAME, TURN, TURN)])
            subprocess.run(["certutil", "-d", "sql:%s/ana.home/.pki/nssdb" % WORK, "-A", "-t", "C,,", "-n", "Turn", "-i", WORK + "/turn-ca.pem"], check=True, capture_output=True)
        held.append(browser.close)
        spy = rtc_lib.SPY
        if relay_only:
            rtc_lib.SPY = spy.replace("constructor(...a){super(...a)", "constructor(a){super({...a,iceTransportPolicy:'relay'})")
        guest = Guest(studio, browser, "Ana")
        rtc_lib.SPY = spy
        guest.enter(5)
        studio.take(5)
    return studio, guest, browser


def in_studio(what):
    with inside("studio"):
        return what()


def connected(guest, seconds=20):
    def pair():
        seen = guest.look()
        return seen if seen["state"] == "connected" and "pair" in seen and "in_video" in seen else None
    try:
        return wait("Ana is over WebRTC", seconds, pair, 0.2)
    except Exception:
        raise Failed("WebRTC connection failed: " + guest.told()) from None


def judge(studio, guest, seconds=5):
    """Media in both directions, and what Program shows."""
    in_studio(lambda: studio.cli("record", "start", "--wait"))
    time.sleep(1)
    a = guest.look()
    time.sleep(seconds)
    b = guest.look()
    in_studio(lambda: studio.cli("record", "stop", "--wait"))
    time.sleep(1)
    check("the return feed arrives", b["in_video"]["frames"] - a["in_video"]["frames"] > 4 * seconds and b["in_audio"]["energy"] > a["in_audio"]["energy"] - 1,
          "%d pictures in %d s, %d packets lost" % (b["in_video"]["frames"] - a["in_video"]["frames"], seconds, b["in_video"]["lost"]))
    take = Take(studio.record)
    share, colours = take.colours(1.5, take.seconds - 0.5)
    check("Ana's camera is on Program", colours == RED_BLUE and share > 0.9, "%s %.2f of %.1f s" % (colours, share, take.seconds))
    tone = take.tone(1.5, take.seconds - 0.5, LOW)
    check("Ana's voice is on Program", tone > 0.02, "%.3f" % tone)
    return b


STUN = ["--guest-rtc-stun", TURN + ":3478"]
RELAY = ["--guest-rtc-turn", TURN + ":3478"]


def forwarded(held):
    """The studio's router forwards the port."""
    studio, guest, _ = call(held, "forwarded", ["--guest-rtc-public", OUTSIDE], first=lambda s: forward("udp", s.rtc))
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    check("directly to the forwarded address", pair[1].endswith("%s:%d" % (OUTSIDE, studio.rtc)), guest.told())
    judge(studio, guest)
    return "a forwarded port"


def stun(held):
    """Nothing is forwarded: both routers are opened from inside."""
    studio, guest, _ = call(held, "stun", STUN)
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    check("directly to the address the STUN server saw", OUTSIDE in pair[1] and "relay" not in " ".join(pair), guest.told())
    judge(studio, guest)
    return "two routers and no forwarding"


def symmetric(held):
    """The guest's router uses another port for every peer, so ours cannot be opened for it."""
    studio, guest, _ = call(held, "symmetric", STUN + RELAY, symmetric=("routerg", "routers"))
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    check("through the relay", TURN in " ".join(pair), guest.told())
    judge(studio, guest)
    return "two symmetric routers"


def relay(held):
    """The browser may use nothing but its own relay."""
    studio, guest, _ = call(held, "relay", RELAY, relay_only=True)
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    check("the browser uses its relay", pair[0].startswith("relay "), guest.told())
    judge(studio, guest)
    return "iceTransportPolicy relay"


def tcp(held):
    """No UDP out of either network."""
    studio, guest, _ = call(held, "tcp", ["--guest-rtc-turn", "tcp:" + TURN + ":3478"], first=lambda s: (no_udp("routers"), no_udp("routerg")))
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    check("both sides reach the relay over TCP", pair[0].startswith("relay tcp") and TURN in pair[1], guest.told())
    judge(studio, guest)
    return "no UDP on either side"


def https(held):
    """The guest's network lets out TCP to port 443 only: the page and the relay are both there."""
    os.environ["FM_RTC_WEB_PORT"] = "443"
    studio, guest, _ = call(held, "https", RELAY + ["--guest-rtc-turn-tls", TURN_NAME], first=lambda s: only_https("routerg"))
    pair, took = (lambda got: (got[0]["pair"], got[1]))(connected(guest))
    seen = guest.page.run("(async()=>{for(const s of (await __peers.at(-1).getStats()).values())if(s.type==='local-candidate'&&s.relayProtocol)return s.relayProtocol+' '+s.url;return '';})()")
    check("the browser reaches the relay over TLS on port 443", pair[0].startswith("relay ") and seen.startswith("tls ") and TURN_NAME + ":443" in seen, guest.told())
    tried = subprocess.run(["ip", "netns", "exec", "guest", "python3", "-c", "import socket;socket.create_connection(('%s',3478),2)" % TURN], capture_output=True)
    check("nothing else gets out of the guest's network", tried.returncode != 0)
    judge(studio, guest)
    return "only port 443 on the guest's side"


def moved(held):
    """The guest's address changes during the call; then nothing passes for a while."""
    studio, guest, _ = call(held, "moved", ["--guest-rtc-public", OUTSIDE], first=lambda s: forward("udp", s.rtc))
    connected(guest)
    before = guest.look()
    ip("net", "ip", "route", "add", MOVED, "dev", "routerg")
    ip("routerg", "ip", "addr", "add", MOVED, "dev", "lo")
    ip("routerg", "iptables", "-t", "nat", "-I", "POSTROUTING", "-o", "wan", "-p", "udp", "-j", "SNAT", "--to", MOVED)
    ip("routerg", "conntrack", "-D", "-p", "udp")
    began = time.monotonic()
    time.sleep(0.5)
    mark = guest.look()["in_video"]["frames"]
    wait("pictures again after the address changed", 20, lambda: guest.look().get("in_video", {"frames": 0})["frames"] > mark + 5, 0.05)
    print("  info the return picture came back %.1f s after the address changed; the same connection: %s" % (time.monotonic() - began, guest.look()["in_video"]["frames"] >= mark), flush=True)
    peers = guest.page.run("__peers.length")
    no_udp("routerg")
    lost = time.monotonic()
    wait("the page notices the silence, tries a new connection, and goes over HTTPS", 60, lambda: guest.page.run("__peers.length") > peers and guest.page.run("__peers.at(-1).connectionState") == "closed", 0.5)
    print("  info UDP was cut; the page had left WebRTC after %.1f s" % (time.monotonic() - lost), flush=True)
    time.sleep(3)
    in_studio(lambda: studio.cli("record", "start", "--wait"))
    time.sleep(6)
    in_studio(lambda: studio.cli("record", "stop", "--wait"))
    time.sleep(1)
    take = Take(studio.record)
    share, colours = take.colours(2, take.seconds - 0.5)
    check("Ana is still on Program, over HTTPS", colours == RED_BLUE and share > 0.8, "%s %.2f" % (colours, share))
    return "a changed address and a cut"


def cut(held):
    """UDP ends during a call with a shared screen. How long the show stands still, and whether the screen comes along."""
    studio, guest, browser = call(held, "cut", ["--guest-rtc-public", OUTSIDE], first=lambda s: forward("udp", s.rtc), inputs=(5, 6), shows="SLIDES")
    connected(guest)
    slides = Page(browser, guest.context, 1280, 720, False)
    slides.call("Emulation.clearDeviceMetricsOverride")
    slides.call("Page.setDocumentContent", {"frameId": slides.call("Page.getFrameTree")["frameTree"]["frame"]["id"], "html": SLIDES})
    guest.page.call("Page.bringToFront")
    in_studio(lambda: guest.grant("mic,camera,chat,screen=6"))
    wait("the page offers the screen", 5, lambda: guest.look()["offer"], 0.1)
    guest.page.press("#screenshare")
    wait("the screen is sent", 10, lambda: "screen" in guest.look()["note"], 0.1)
    time.sleep(3)
    in_studio(lambda: studio.cli("record", "start", "--wait"))
    began = time.monotonic()
    time.sleep(3)
    no_udp("routerg")
    lost = time.monotonic()
    wait("the page has left WebRTC", 30, lambda: guest.page.run("__peers.at(-1).connectionState") == "closed", 0.05)
    left = time.monotonic() - lost
    time.sleep(max(0, 12 - left))
    note = guest.look()["note"]
    in_studio(lambda: studio.take(6))
    time.sleep(2)
    since = time.monotonic() - began
    time.sleep(4)
    until = time.monotonic() - began
    in_studio(lambda: studio.cli("record", "stop", "--wait"))
    time.sleep(1)
    take, at = Take(studio.record), lost - began
    # The longest time without a new picture of the camera, while it was on Program.
    new = [at] + [t / 25 for t in range(int(at * 25), int((at + 11) * 25)) if take.changes(t / 25, (t + 2) / 25)] + [at + 11]
    still = max(b - a for a, b in zip(new, new[1:]))
    quiet, run = 0, 0
    for tenth in range(int(at * 10), int((at + 11) * 10)):
        run = 0 if take.tone(tenth / 10, tenth / 10 + 0.11, LOW) > 0.02 else run + 1
        quiet = max(quiet, run / 10)
    print("  info after the cut: the page left WebRTC after %.1f s; the camera on Program stood still for %.1f s, the voice was away for %.1f s" % (left, still, quiet), flush=True)
    check("the show has the guest again in under 5 s", still < 5 and quiet < 5, "%.1f and %.1f s" % (still, quiet))
    share, colours = take.colours(since, until)
    check("the shared screen came along, over HTTPS", colours == ("RG", "GB") and share > 0.9 and "screen" in note, "%s %.2f" % (colours, share))
    return "a cut during a shared screen"


def loss(held):
    """Packets lost at random, both ways."""
    studio, guest, _ = call(held, "loss", ["--guest-rtc-public", OUTSIDE], first=lambda s: forward("udp", s.rtc))
    connected(guest)
    for percent in (0, 5, 10):
        if percent:
            subprocess.run(["ip", "netns", "exec", "routerg", "iptables", "-D", "FORWARD", "1"] if percent == 10 else ["true"], check=True)
            ip("routerg", "iptables", "-I", "FORWARD", "-p", "udp", "-m", "statistic", "--mode", "random", "--probability", str(percent / 100), "-j", "DROP")
            time.sleep(4)
        in_studio(lambda: studio.cli("record", "start", "--wait"))
        time.sleep(1)
        a = guest.look()
        time.sleep(10)
        b = guest.look()
        in_studio(lambda: studio.cli("record", "stop", "--wait"))
        time.sleep(1)
        take = Take(studio.record)
        changed = take.changes(1.5, take.seconds - 0.5) / (take.seconds - 2)
        back = (b["in_video"]["frames"] - a["in_video"]["frames"]) / 10
        print("  info %d%% loss: Program changes %.1f times a second (of 12), return %.1f pictures a second, freezes %d, tone %.3f, browser sent %d again" % (
            percent, changed, back, b["in_video"]["freezes"] - a["in_video"]["freezes"], take.tone(1.5, 5, LOW), b["out_video"]["again"] - a["out_video"]["again"]), flush=True)
        check("%d%% loss: picture and voice still arrive" % percent, changed > (7 if percent < 10 else 4) and back > (4 if percent < 10 else 2.5) and take.tone(1.5, 5, LOW) > 0.02)
    return "0, 5 and 10 % loss"


if __name__ == "__main__":
    held, name, code = [], sys.argv[1], 1
    try:
        line = {f.__name__: f for f in (forwarded, stun, symmetric, relay, tcp, https, moved, cut, loss)}[name](held)
        code = 0
    except Failed as why:
        print("FAIL %s: %s" % (name, why), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS %s: %d checks, %s" % (name, web_cdp.CHECKS[0], line), flush=True)
    sys.exit(code)
