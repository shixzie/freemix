"""The places of the web door without TLS in the real freemixd: 256, and the oldest unused connection gives way.

A page that is in use asks over one connection all the time, as the control room does, and must never lose it.
usage: FM_BIN=... FM_WORK=... plain_places.py [CROWD]...     1 says nothing, 2 never sends its bodies, 3 never reads; all without a number
"""
import http.client, os, random, socket, struct, sys, threading, time, zlib
import web_daemon
from web_cdp import Failed

PLACES, CROWD, SMALL = 256, 400, 2304
# With fewer held, a crowd was turned away or never taken in, and shows nothing.
FEWEST = PLACES * 3 // 4
# Seconds that the page in use may wait for an answer. Its connection gives up after ten.
SLOWEST = 5


class Show(web_daemon.Daemon):
    """Program is a picture of noise. The demo's own colours make one of 500 bytes, and thousands of those fill no line."""

    def make_title(self): pass

    def noise(self):
        wide, high, part = 320, 180, lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
        dots = random.Random(16)
        rows = b"".join(b"\0" + dots.randbytes(wide * 3) for _ in range(high))
        os.makedirs(os.path.join(self.bundle, "assets"), exist_ok=True)
        with open(os.path.join(self.bundle, "assets", "noise.png"), "wb") as f:
            f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", wide, high, 8, 2, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))
        self.cli("remote", "127.0.0.1:%d" % self.control, "input", "add", "51", "Noise", "image:asset://noise.png")
        self.ask("cut 51")


class Page(threading.Thread):
    """Asks for the state every 0.2 s over one connection until it is told to stop."""
    def __init__(self, show):
        super().__init__(daemon=True)
        self.link, self.ending = show.connect(), False
        self.head = {"Authorization": "Bearer " + show.keys["viewer"]}
        self.answers, self.longest, self.lost = 0, 0.0, None
        # When the last question that has an answer was asked.
        self.asked = 0.0

    def run(self):
        try:
            self.link.connect()
            line = self.link.sock
            while not self.ending:
                began = time.monotonic()
                self.link.request("GET", "/api/status", headers=self.head)
                got = self.link.getresponse()
                got.read()
                if got.status != 200 or self.link.sock is not line: raise OSError("answered %d, same connection: %s" % (got.status, self.link.sock is line))
                self.answers, self.longest, self.asked = self.answers + 1, max(self.longest, time.monotonic() - began), began
                time.sleep(0.2)
        except (OSError, http.client.HTTPException) as why:
            self.lost = repr(why)


def crowd(port, words):
    out = []
    for _ in range(CROWD):
        s = socket.socket()
        # What it never reads fills the server's side sooner.
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, SMALL)
        s.settimeout(5)
        s.connect(("127.0.0.1", port))
        if words:
            try: s.sendall(words)
            except OSError: pass
        s.setblocking(False)
        out.append(s)
    return out


def holds():
    """Bytes that a connection of this machine takes for somebody who reads nothing."""
    door = socket.create_server(("127.0.0.1", 0))
    s = socket.socket()
    s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, SMALL)
    s.connect(door.getsockname())
    end, _ = door.accept()
    end.setblocking(False)
    n = 0
    for _ in range(3):
        try:
            while True: n += end.send(bytes(200_000))
        except BlockingIOError: time.sleep(0.2)
    for x in (end, s, door): x.close()
    return n


def never_read(show):
    """Requests for more answers than a connection takes."""
    head = b"GET /api/monitor/program HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nAuthorization: Bearer %s\r\n\r\n" % (show.port, show.keys["viewer"].encode())
    # Just after the cut it is still the last one.
    end = time.monotonic() + 20
    while True:
        status, picture = show.api("GET", "/api/monitor/program", role="viewer")
        if status == 200 and len(picture) >= 5_000 or time.monotonic() > end: break
        time.sleep(0.2)
    if status != 200 or len(picture) < 5_000: raise Failed("the picture that the third crowd asks for: %d, %d bytes" % (status, len(picture)))
    room = holds()
    count = room * 3 // 2 // len(picture) + 2
    print("  one connection takes %d bytes unread, a picture has %d: each of the crowd asks for %d" % (room, len(picture), count), flush=True)
    return head * count


def full(port):
    """How many of the server's sockets hold bytes that nobody takes."""
    n = 0
    for line in open("/proc/net/tcp").read().splitlines()[1:]:
        part = line.split()
        if part[1].endswith(":%04X" % port) and part[3] == "01" and int(part[4].split(":")[0], 16) > 0: n += 1
    return n


def places(port):
    """The connections that the daemon itself holds. One that it has closed has no inode any more, whatever its client still sees."""
    n = 0
    for line in open("/proc/net/tcp").read().splitlines()[1:]:
        part = line.split()
        if part[1].endswith(":%04X" % port) and part[3] != "0A" and part[9] != "0": n += 1
    return n


def not_taken_in(port):
    """Established connections that the daemon has not accepted yet. They have no inode either, so `places` does not see them."""
    n = 0
    for line in open("/proc/net/tcp").read().splitlines()[1:]:
        part = line.split()
        if part[1].endswith(":%04X" % port) and part[3] == "01" and part[9] == "0": n += 1
    return n


def still_open(lines):
    """As the clients see it: with answers that nobody read, a closed connection looks open."""
    n = 0
    for s in lines:
        try:
            if s.recv(1, socket.MSG_PEEK) != b"": n += 1
        except BlockingIOError: n += 1
        except OSError: pass
    return n


def opens_a_page(show, within):
    """How long a browser that tries again waits for the sign-in page. One question alone may take ten seconds."""
    began = time.monotonic()
    while time.monotonic() - began < within:
        link = show.connect()
        try:
            link.request("GET", "/")
            if link.getresponse().status in (200, 302, 303):
                took = time.monotonic() - began
                if took > within: raise Failed("a new page came after %.2f s, wanted within %d" % (took, within))
                return took
        except (OSError, http.client.HTTPException): pass
        finally: link.close()
        time.sleep(0.1)
    raise Failed("no page within %.0f s" % within)


def stand(show, page, name, words, most):
    lines = crowd(show.port, words)
    try:
        end = time.monotonic() + 10
        while not_taken_in(show.port) and time.monotonic() < end: time.sleep(0.05)
        waiting = not_taken_in(show.port)
        if waiting: raise Failed("the daemon has not taken in %d connections after 10 s, so their count shows nothing" % waiting)
        time.sleep(0.3)
        if name == "ask and never read":
            end = time.monotonic() + 4
            while full(show.port) < FEWEST and time.monotonic() < end: time.sleep(0.1)
            if full(show.port) < FEWEST: raise Failed("only %d connections are full, so this crowd shows nothing" % full(show.port))
        left, seen = places(show.port), still_open(lines)
        print("  the daemon holds %d connections, those of the page in use among them; %d of the crowd look open to their clients" % (left, seen), flush=True)
        if not FEWEST <= left <= PLACES: raise Failed("%d connections are held beside %d that %s, wanted %d to %d" % (left, CROWD, name, FEWEST, PLACES))
        stood = time.monotonic()
        took = opens_a_page(show, most)
        # An answer that was asked for and came while the crowd stood.
        end = time.monotonic() + SLOWEST
        while page.asked < stood and not page.lost and time.monotonic() < end: time.sleep(0.05)
        if page.lost: raise Failed("the page in use lost its connection beside those that %s: %s" % (name, page.lost))
        if page.asked < stood or page.longest > SLOWEST:
            raise Failed("the page in use stood still beside those that %s: %.1f s since its last answered question, its slowest answer %.2f s" % (name, time.monotonic() - page.asked, page.longest))
        print("PASS %d connections that %s: %d are held, and a new page is there after %.2f s" % (CROWD, name, left, took), flush=True)
    finally:
        for s in lines: s.close()


chosen = [int(n) for n in sys.argv[1:]] or [1, 2, 3]
show = Show("plain", tls=False, media=("--native-media",))
page = Page(show)
try:
    show.noise()
    page.start()
    time.sleep(1)
    if page.lost or not page.answers: raise Failed("the page in use has no answer before the crowd: %s" % page.lost)
    # A body that never comes, within what a stranger may send.
    held = b"POST /login HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 4000\r\n\r\nx" % show.port
    # Before the rule for the last kind, its connections kept their places for 30 s.
    crowds = (("say nothing", lambda: b"", 3), ("never send their bodies", lambda: held, 8), ("ask and never read", lambda: never_read(show), 12))
    for n in chosen:
        name, words, most = crowds[n - 1]
        stand(show, page, name, words(), most)
        time.sleep(1)
    page.ending = True
    page.join(12)
    if page.lost: raise Failed("the page in use lost its connection: %s" % page.lost)
    print("PASS a page in use kept its one connection beside each crowd: %d answers, the slowest %.2f s" % (page.answers, page.longest), flush=True)
finally:
    page.ending = True
    show.stop()
