"""The places of the web door without TLS in the real freemixd: 256, and the oldest unused connection gives way.

A page that is in use asks over one connection all the time, as the control room does, and must never lose it.
usage: FM_BIN=... FM_WORK=... plain_places.py
"""
import http.client, socket, threading, time
import web_daemon
from web_cdp import Failed

PLACES, CROWD = 256, 400


class Show(web_daemon.Daemon):
    def make_title(self): pass


class Page(threading.Thread):
    """Asks for the state every 0.2 s over one connection until it is told to stop."""
    def __init__(self, show):
        super().__init__(daemon=True)
        self.link, self.ending = show.connect(), False
        self.head = {"Authorization": "Bearer " + show.keys["viewer"]}
        self.answers, self.longest, self.lost = 0, 0.0, None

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
                self.answers, self.longest = self.answers + 1, max(self.longest, time.monotonic() - began)
                time.sleep(0.2)
        except (OSError, http.client.HTTPException) as why:
            self.lost = repr(why)


def crowd(port, words):
    out = []
    for _ in range(CROWD):
        s = socket.create_connection(("127.0.0.1", port), timeout=5)
        if words:
            try: s.sendall(words)
            except OSError: pass
        s.setblocking(False)
        out.append(s)
    return out


def still_open(lines):
    n = 0
    for s in lines:
        try:
            if s.recv(1, socket.MSG_PEEK) != b"": n += 1
        except BlockingIOError: n += 1
        except OSError: pass
    return n


def opens_a_page(show, within):
    """How long a browser that tries again waits for the sign-in page."""
    began = time.monotonic()
    while time.monotonic() - began < within:
        link = show.connect()
        try:
            link.request("GET", "/")
            if link.getresponse().status in (200, 302, 303): return time.monotonic() - began
        except (OSError, http.client.HTTPException): time.sleep(0.1)
        finally: link.close()
    raise Failed("no page within %.0f s" % within)


show = Show("plain", tls=False)
page = Page(show)
try:
    page.start()
    time.sleep(1)
    if page.lost or not page.answers: raise Failed("the page in use has no answer before the crowd: %s" % page.lost)
    # A body that never comes, within what a stranger may send.
    held = b"POST /login HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 4000\r\n\r\nx" % show.port
    for name, words, most in (("say nothing", b"", 3), ("never send their bodies", held, 8)):
        lines = crowd(show.port, words)
        time.sleep(0.3)
        left = still_open(lines)
        if not 1 <= left <= PLACES: raise Failed("%d of %d connections that %s are open, wanted 1 to %d" % (left, CROWD, name, PLACES))
        took = opens_a_page(show, most)
        if page.lost: raise Failed("the page in use lost its connection beside those that %s: %s" % (name, page.lost))
        print("PASS %d connections that %s: %d stay, and a new page is there after %.2f s" % (CROWD, name, left, took), flush=True)
        for s in lines: s.close()
        time.sleep(1)
    page.ending = True
    page.join(10)
    if page.lost or page.answers < 10: raise Failed("the page in use: %d answers, %s" % (page.answers, page.lost))
    print("PASS a page in use kept its one connection through both crowds: %d answers, the slowest %.2f s" % (page.answers, page.longest), flush=True)
finally:
    page.ending = True
    show.stop()
