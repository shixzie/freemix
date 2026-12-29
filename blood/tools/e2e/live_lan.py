"""See live_lan.sh.

A figure of the daemon is the average of the last `window_ms`. Each is compared with what the client received in the same
time, and then the averages of all samples. The clients count body bytes, as the daemon does. Allowed: 6 % for a client
that keeps up and for the sum of all, 15 % for the slow one, whose segment is still on its way when the daemon has given
it to the system.

seats: over loopback the system takes a whole segment at once from the daemon, however slowly the client reads. With small
packets and a small receive buffer it cannot, so the daemon sees the slow client's bytes move for as long as it reads.

page: Program shows noise first and then one colour. How long the browser goes on showing noise after the cut is the delay."""
import http.client, json, os, re, signal, socket, subprocess, sys, threading, time, urllib.request

BIN, WORK, OPERATOR, VIEWER, ADMIN = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER", "ADMIN"))
SECONDS = int(os.environ.get("FM_SECONDS", "40"))
MODE = sys.argv[1]
PLACES = {"rates": 4, "seats": 32, "page": 4}[MODE]
PIN = "48261507" if MODE == "page" else ""
SLOW = 0.45                                     # of the stream's own rate
stop = threading.Event()


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def cli(*args, token=OPERATOR, **more):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=token, **more)
    return subprocess.run([BIN + "/freemix-cli", *args], capture_output=True, text=True, env=env, timeout=60)


class Viewer(threading.Thread):
    """A browser's part in it: a cookie, the playlist twice a second, each new segment once, on a host of its own."""

    def __init__(self, number, pace=None):
        super().__init__(daemon=True)
        self.address, self.pace, self.cookie = "127.0.1.%d" % number, pace, ""
        self.got, self.total, self.pieces, self.faults, self.leave = [(time.monotonic(), 0)], 0, [], [], threading.Event()

    def ask(self, method, path, body=None):
        c = http.client.HTTPConnection("127.0.0.1", LAN, timeout=20, source_address=(self.address, 0))
        try:
            c.request(method, path, body, {"Cookie": self.cookie} if self.cookie else {})
            r = c.getresponse()
            began, size, out = time.monotonic(), 0, []
            while True:
                part = r.read(16384)
                if not part:
                    break
                out.append(part)
                size += len(part)
                if path.startswith("/live/") and r.status == 200:
                    self.total += len(part)
                    self.got.append((time.monotonic(), self.total))
                if self.pace and path.endswith(".m4s"):
                    time.sleep(max(0, began + size / self.pace() - time.monotonic()))
            return r.status, b"".join(out), r.headers
        finally:
            c.close()

    def join(self, pin=PIN):
        status, body, headers = self.ask("POST", "/v1/live/session", "pin=" + pin)
        if status == 204:
            self.cookie = headers["Set-Cookie"].split(";")[0]
        return status, body

    def run(self):
        while not stop.is_set() and not self.leave.wait(0.5):
            try:
                status, body, _ = self.ask("GET", "/live/index.m3u8")
                if status != 200:
                    self.faults.append("playlist %d" % status)
                    continue
                rows = [r for r in body.decode().split("\n") if r.startswith("seg-")]
                fresh = [r for r in rows if not self.pieces or r > self.pieces[-1]]
                # Who falls behind goes on with the newest, as a live player does.
                for leaf in fresh[-1:] if self.pace or not self.pieces else fresh:
                    status = self.ask("GET", "/live/" + leaf)[0]
                    if status == 200:
                        self.pieces.append(leaf)
                    else:
                        self.faults.append("%s %d" % (leaf, status))
            except (OSError, http.client.HTTPException) as e:
                self.faults.append(repr(e))

    def at(self, moment):
        """Bytes received up to then."""
        rows, low, high = self.got, 0, len(self.got)
        while low + 1 < high:
            mid = (low + high) // 2
            if rows[mid][0] <= moment:
                low = mid
            else:
                high = mid
        return rows[low][1] if rows[low][0] <= moment else 0

    def kbps(self, begin, end):
        return (self.at(end) - self.at(begin)) * 8 / 1000 / (end - begin)

    def skipped(self):
        n = [int(p[4:-4]) for p in self.pieces]
        return sum(b - a - 1 for a, b in zip(n, n[1:]))


def status():
    """The line of the command, and the viewers' lines by number."""
    began = time.monotonic()
    r = cli("remote", "127.0.0.1:%d" % CONTROL, "live-lan", "status")
    if r.returncode != 0:
        return began, {}, {}, r.stderr
    line, rows = {}, {}
    for text in r.stdout.splitlines():
        pairs = dict(re.findall(r"(\w+)=(\S+)", text))
        m = re.match(r"live-lan viewer (\d+) ", text)
        if m:
            rows[int(m[1])] = {k: int(v) for k, v in pairs.items()}
        elif text.startswith("live-lan "):
            line = pairs
    return time.monotonic(), line, rows, r.stdout


def wait(what, seconds, ready):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        last = status()
        if ready(last):
            return last
        time.sleep(0.5)
    check(what, False, last[3][-400:] + open(WORK + "/log").read()[-600:])


def rates(line, rows, text):
    """The figures, and that nothing names a viewer. Returns the viewers and everything that was said of them."""
    check("while it is live, status has the measured and the calculated figures", {"sent_kbps", "window_ms", "planned_seat_kbps", "planned_full_kbps", "turned_away"} <= set(line), text.strip()[-300:])
    seat = int(line["planned_seat_kbps"])
    check("a full house is calculated from the encoder's rates", seat == 4128 and int(line["planned_full_kbps"]) == seat * PLACES, (seat, line["planned_full_kbps"]))
    check("nobody watches and nothing is sent", line["viewers"] == "0" and line["sent_kbps"] == "0" and not rows, text.strip()[-300:])

    first, second = Viewer(1), Viewer(2)
    rate = lambda: max(20000, SLOW * first.kbps(max(first.got[0][0], time.monotonic() - 10), time.monotonic()) * 125)
    slow = Viewer(3, rate)
    for v in (first, second):
        check("a viewer joins", v.join()[0] == 204)
        v.start()
    time.sleep(6)
    check("a viewer joins", slow.join()[0] == 204)
    slow.start()
    time.sleep(14)
    everyone = {1: first, 2: second, 3: slow}
    samples, saw = [], ""
    end = time.monotonic() + SECONDS
    while time.monotonic() < end:
        now, line, rows, text = status()
        saw += text
        if set(rows) == set(everyone) and int(line["window_ms"]) > 0:
            samples.append((now, int(line["window_ms"]) / 1000, int(line["sent_kbps"]), rows))
        time.sleep(0.7)
    check("three viewers are listed by number", len(samples) >= SECONDS / 4, "%d samples; %s" % (len(samples), text.strip()[-300:]))
    mean = lambda values: sum(values) / len(values)
    lines = [("viewer %d%s" % (n, ", slow" if v is slow else ""), 0.15 if v is slow else 0.06, mean([s[3][n]["sent_kbps"] for s in samples]), mean([v.kbps(s[0] - s[1], s[0]) for s in samples]))
             for n, v in everyone.items()]
    lines.append(("all together", 0.06, mean([s[2] for s in samples]), sum(l[3] for l in lines)))
    for name, by, said, received in lines:
        print("     %-15s the daemon says %6.0f kbit/s, received %6.0f, %+.1f %%" % (name, said, received, (said / received - 1) * 100 if received else 0), flush=True)
    for name, by, said, received in lines:
        check("%s: within %d %% of what was received" % (name, by * 100), received > 300 and abs(said / received - 1) <= by, "%.0f and %.0f kbit/s" % (said, received))
    check("the slow one is told apart", lines[2][2] < 0.7 * lines[0][2], "%.0f and %.0f kbit/s" % (lines[2][2], lines[0][2]))
    # The slow one may have asked for one more between the two looks.
    before = slow.skipped()
    _, _, rows, _ = status()
    time.sleep(3)
    after = slow.skipped()
    check("segments that the slow one jumped over are counted", before > 5 and before <= rows[3]["skipped"] <= after + 3, (before, rows[3]["skipped"], after))
    check("nobody else jumped over more than it did", all(rows[n]["skipped"] <= everyone[n].skipped() + 1 for n in (1, 2)), [(rows[n]["skipped"], everyone[n].skipped()) for n in (1, 2)])

    fourth = Viewer(4)
    check("the last place is taken", fourth.join()[0] == 204)
    fourth.start()
    wait("four viewers", 20, lambda s: len(s[2]) == PLACES)
    for v in (Viewer(5), Viewer(5), Viewer(6)):
        got = v.join()
        check("the next is told that the house is full", got == (503, b"full"), got)
    _, line, rows, text = wait("those who were turned away are counted, each address once", 10, lambda s: s[1].get("turned_away") == "2")
    check("those who were turned away are counted, each address once", True, "turned_away=2, though one asked twice")
    fourth.leave.set()
    _, line, rows, text = wait("who left is off the list", 30, lambda s: 4 not in s[2])
    check("who left is off the list", set(rows) == {1, 2, 3}, sorted(rows))
    again = Viewer(7)
    check("the free place goes to the next, who gets a number of its own", again.join()[0] == 204)
    again.start()
    _, _, rows, text = wait("a fifth number", 20, lambda s: 5 in s[2])
    saw += text

    project = json.loads(cli("agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % CONTROL).stdout)["project"]
    r = cli("agent", "call", "outputs.get", "{}", "--control", "127.0.0.1:%d" % CONTROL, "--project", project)
    check("an agent reads the same", r.returncode == 0 and len(json.loads(r.stdout)["liveLan"]["load"]["viewers"]) == PLACES, (r.stdout + r.stderr)[-400:])
    saw += r.stdout
    check("the viewers had no trouble", sum(len(v.faults) for v in (first, second, slow)) <= 3, first.faults[:2] + second.faults[:2] + slow.faults[:2])
    return (first, second, slow, fourth, again), saw


class Slow:
    """A viewer on a line with small packets that reads at a pace of its own, over one connection for each request."""

    def __init__(self, number):
        self.address, self.cookie = "127.0.1.%d" % number, ""
        self.taken = self.size = 0
        self.whole = self.why = None            # when it last had a whole segment, and how a request ended early

    def ask(self, method, path, body="", pace=None):
        """`pace` gets the length of the answer and returns bytes a second."""
        s = socket.socket()
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_MAXSEG, 1400)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4096)
        s.settimeout(20)
        s.bind((self.address, 0))
        try:
            s.connect(("127.0.0.1", LAN))
            s.sendall(("%s %s HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nCookie: %s\r\nContent-Length: %d\r\nConnection: close\r\n\r\n%s" % (method, path, LAN, self.cookie, len(body), body)).encode())
            data = b""
            while b"\r\n\r\n" not in data:
                part = s.recv(1024)
                if not part:
                    raise OSError("no answer")
                data += part
            head, data = data.split(b"\r\n\r\n", 1)
            head = head.decode()
            code = int(head.split()[1])
            length = int((re.findall(r"(?i)content-length: (\d+)", head) or [0])[0])
            m = re.search(r"(?i)set-cookie: ([^;]+)", head)
            if m:
                self.cookie = m[1]
            began, got, keep = time.monotonic(), len(data), length < 65536
            while got < length and not stop.is_set():
                part = s.recv(1024)
                if not part:
                    raise OSError("cut off after %d of %d bytes and %.1f s" % (got, length, time.monotonic() - began))
                got += len(part)
                if keep:
                    data += part
                if pace:
                    self.taken, self.size = got, length
                    time.sleep(max(0, began + got / pace(length) - time.monotonic()))
            return code, data
        finally:
            s.close()

    def join(self):
        return self.ask("POST", "/v1/live/session", "pin=")

    def newest(self):
        code, body = self.ask("GET", "/live/index.m3u8")
        return code, ([r for r in body.decode().split("\n") if r.startswith("seg-")] or [None])[-1]

    def watch(self, pace, leave):
        """Segment after segment. What ends one early does not end the viewer."""
        while not stop.is_set() and not leave.is_set():
            try:
                code, leaf = self.newest()
                if code != 200 or not leaf:
                    self.why = "playlist %d" % code
                    time.sleep(1)
                    continue
                if self.ask("GET", "/live/" + leaf, pace=pace)[0] == 200:
                    self.whole = time.monotonic()
            except OSError as e:
                self.why = str(e)

    def start(self, pace):
        leave = threading.Event()
        t = threading.Thread(target=self.watch, args=(pace, leave), daemon=True)
        t.start()
        return leave, t


def seats(line, rows, text):
    """Thirty-one ordinary viewers and a slow one, and a thirty-third who asks again and again."""
    page = http.client.HTTPConnection("127.0.0.1", LAN, timeout=20)
    page.request("GET", "/?lang=en")
    page = page.getresponse().read().decode()
    check("the page says 'All viewer places are taken' for the answer 'full'", re.search(r"==='full';.{0,80}full\?t\('All viewer places are taken", page, re.S))
    crowd = [Viewer(n) for n in range(1, PLACES)]

    def easy(v):
        """Enough to keep a place: a whole segment every four seconds."""
        while not stop.is_set():
            try:
                rows = [r for r in v.ask("GET", "/live/index.m3u8")[1].decode().split("\n") if r.startswith("seg-")]
                if v.ask("GET", "/live/" + rows[-1])[0] != 200:
                    v.faults.append("segment")
            except (OSError, IndexError, http.client.HTTPException) as e:
                v.faults.append(repr(e))
            stop.wait(4)

    for v in crowd:
        check("an ordinary viewer joins", v.join()[0] == 204) if v is crowd[0] else v.join()
        threading.Thread(target=easy, args=(v,), daemon=True).start()
    slow, late, later = Slow(100), Viewer(101), Viewer(102)
    check("the slow viewer joins", slow.join()[0] == 204)
    honest, thread = slow.start(lambda length: length / 20)
    began = time.monotonic()
    wait("the house is full", 20, lambda s: s[1].get("viewers") == str(PLACES))
    time.sleep(max(0, began + 15 - time.monotonic()))
    check("after 15 s the slow viewer is still in its first segment", slow.whole is None and slow.taken > 100000, "%d of %d bytes, %s" % (slow.taken, slow.size, slow.why or "no fault"))
    _, line, _, text = status()
    check("and still counted", line["viewers"] == str(PLACES), text.splitlines()[0])
    got = late.join()
    check("the thirty-third is told that the house is full", got == (503, b"full"), got)
    while time.monotonic() < began + 45:
        got = late.join()
        if got != (503, b"full"):
            check("the slow viewer keeps its place for 45 s", False, "%s after %.1f s" % (got, time.monotonic() - began))
        time.sleep(1)
    check("the slow viewer keeps its place for 45 s", slow.whole is not None, "it had its last whole segment %.1f s ago; %s" % (time.monotonic() - slow.whole, slow.why or "no fault") if slow.whole else slow.why)

    # From the end of a whole segment it only trickles: fast enough that the daemon sees bytes move, too slow for a segment in 30 s.
    honest.set()
    thread.join(60)
    since = slow.whole
    trickle, thread = slow.start(lambda length: 7000)
    while True:
        got, now = late.join(), time.monotonic() - since
        if got[0] == 204 or now > 60:
            break
        check("a place that is not free is refused with 'full'", got == (503, b"full"), got) if got != (503, b"full") else None
        time.sleep(0.5)
    check("who only trickles gives its place to the next after 30 s, not sooner", got[0] == 204 and 27 <= now <= 36, "%.1f s after its last whole segment; %d of %d bytes; %s" % (now, slow.taken, slow.size, slow.why or "no fault"))
    check("the thirty-third watches", late.ask("GET", "/live/index.m3u8")[0] == 200)
    late.start()
    trickle.set()
    got = slow.join()
    check("who lost the place is told that the house is full", got == (503, b"full"), got)
    late.leave.set()
    threading.Thread.join(late, 30)         # `join` of a viewer asks for a place
    until, got, cookie = time.monotonic() + 30, None, slow.cookie
    while time.monotonic() < until and got != 204:
        got = slow.join()[0]
        time.sleep(0.5)
    check("when a place is free it gets in with the cookie it had", got == 204 and slow.cookie == cookie and slow.newest()[0] == 200, "%s, %s cookie" % (got, "the same" if slow.cookie == cookie else "another"))
    time.sleep(1)
    got = later.join()
    check("it is not sent away again before its first segment", got == (503, b"full"), got)
    # The daemon counts anew once a second.
    counted = "two were turned away, and the one who lost its place"
    _, line, _, text = wait(counted, 10, lambda s: s[1].get("turned_away") == "3")
    check(counted, True, "turned_away=3")
    check("the ordinary viewers had no trouble", sum(len(v.faults) for v in crowd) <= 3, [v.faults[:1] for v in crowd if v.faults][:3])
    return tuple(crowd) + (slow, late), text


# What a person at the browser sees. `spread` is how far the brightest and the darkest place of the picture lie apart.
LOOK = """(()=>{const v=document.getElementById('v'),q=v.getVideoPlaybackQuality();let spread=-1;
if(v.videoWidth){const c=document.createElement('canvas');c.width=64;c.height=36;const g=c.getContext('2d');g.drawImage(v,0,0,64,36);
const d=g.getImageData(0,0,64,36).data;let a=255,b=0;for(let i=0;i<d.length;i+=4){a=Math.min(a,d[i]);b=Math.max(b,d[i])}spread=b-a}
return {at:v.currentTime,wide:v.videoWidth,high:v.videoHeight,frames:q.totalVideoFrames,spread,hidden:v.hidden,said:document.getElementById('m').textContent,form:!document.getElementById('f').hidden}})()"""


class Known:
    """Only so that its cookie is looked for in what the daemon says."""

    def __init__(self, cookie):
        self.cookie = cookie


def cut():
    """To Preview, where the one colour waits."""
    q = urllib.request.Request("http://127.0.0.1:%d/api/switch/cut" % HTTP, data=b'{"idempotency_key":"lan-cut"}', method="POST",
                               headers={"Authorization": "Bearer " + OPERATOR, "Content-Type": "application/json"})
    urllib.request.urlopen(q, timeout=10).read()


class Holders:
    """Eighty connections from twenty addresses that never ask for anything. One that ends is opened again."""

    def __init__(self):
        self.done, self.opened, self.early = threading.Event(), 0, 0
        self.threads = [threading.Thread(target=self.hold, args=("127.0.3.%d" % (1 + n % 20),), daemon=True) for n in range(80)]
        for t in self.threads:
            t.start()

    def hold(self, address):
        while not self.done.is_set():
            s, began = socket.socket(), None
            try:
                s.bind((address, 0))
                s.settimeout(1)
                s.connect(("127.0.0.1", LAN))
                began = time.monotonic()
                self.opened += 1
                while not self.done.is_set():
                    try:
                        if not s.recv(100):
                            break
                    except socket.timeout:
                        continue
            except OSError:
                pass
            finally:
                s.close()
            # The daemon waits 5 s for a request. Sooner means that the place was needed for somebody else, but a
            # connection that ends at once was never let in, and says nothing about that.
            self.early += began is not None and not self.done.is_set() and 0.2 <= time.monotonic() - began < 4
            self.done.wait(0.2)

    def stop(self):
        self.done.set()
        for t in self.threads:
            t.join(5)


def page(line, rows, text):
    """The viewer page in a real Chromium: a wrong PIN, the right one, the picture and its delay, and then many addresses."""
    import web_cdp
    browser = web_cdp.Browser()
    try:
        return page_story(browser, web_cdp)
    except web_cdp.Failed as why:
        check("the browser's part", False, why)
    finally:
        browser.close()


def page_story(browser, web_cdp):
    first = browser.page(browser.context(), 800, 600, False)
    look = lambda p=first: p.safe(LOOK) or {}
    until = lambda name, seconds, ready, p=first: web_cdp.wait(name, seconds, lambda: ready(look(p)), 0.05)
    first.open("http://127.0.0.1:%d/?lang=en" % LAN)
    until("the page asks for the PIN", 10, lambda s: s.get("form") and s["said"] == "Enter the PIN to watch." and s["hidden"])
    first.type("11111111")
    first.press("#watch")
    until("a wrong PIN is refused in words", 10, lambda s: s.get("said") == "That PIN is not right.")
    s = look()
    media = [u for _, _, u in first.requests if "/live/" in u and "/v1/" not in u]
    check("a wrong PIN is refused, and the page asks again without a picture", s["form"] and s["hidden"] and not media, s)
    r = status()
    check("and nobody watches", r[1]["viewers"] == "0", r[3].splitlines()[0])

    first.type(PIN)
    first.press("#watch")
    until("the right PIN shows the picture", 30, lambda s: s.get("frames", 0) > 0 and not s["hidden"] and s["spread"] > 60)
    a = look()
    time.sleep(10)
    b = look()
    check("the picture plays on: at least 8 s of it and 200 pictures in 10 s", b["at"] - a["at"] >= 8 and b["frames"] - a["frames"] >= 200 and b["wide"] == 640 and b["high"] == 360 and b["said"] == "",
          "%.1f s, %d pictures, %dx%d, %r" % (b["at"] - a["at"], b["frames"] - a["frames"], b["wide"], b["high"], b["said"]))
    wait("one viewer watches", 10, lambda s: s[1].get("viewers") == "1")
    cut()
    began = time.monotonic()
    until("the browser shows the new picture", 30, lambda s: 0 <= s.get("spread", -1) < 12)
    took = time.monotonic() - began
    check("a cut on Program is seen in the browser after 15 s at most, and not at once", 0.5 < took <= 15, "%.1f s" % took)

    # Somebody who knows the PIN, before the strangers come.
    friend = Viewer(1)
    check("a friend knows the PIN", friend.join()[0] == 204)
    other = browser.page(browser.context(), 800, 600, False)
    other.open("http://127.0.0.1:%d/?lang=en" % LAN)
    said = ""
    for _ in range(6):
        until("the page asks for the PIN", 10, lambda s: s.get("form") and s["said"], other)
        before = len(other.responses), sum(m == "POST" for _, m, _ in other.requests)
        other.type("22222222")
        other.press("#watch")
        web_cdp.wait("an answer", 10, lambda: sum(m == "POST" for _, m, _ in other.requests) > before[1])
        time.sleep(0.5)
        said = look(other).get("said", "")
        if said.startswith("Too many"):
            break
    m = re.match(r"Too many wrong PINs\. Seconds to wait: (\d+)$", said)
    check("after five wrong PINs the page says how long to wait", m and 50 <= int(m[1]) <= 60, said)

    # Each address tries twice, so that none of them is locked out by itself.
    tried, got = 0, None
    for n in range(1, 41):
        v = Viewer(n)
        v.address = "127.0.2.%d" % n
        for _ in range(2):
            got = v.ask("POST", "/v1/live/session", "pin=33333333")
            tried += got[0] == 401
        if got[0] == 429:
            break
    check("all addresses together get 60 wrong PINs a minute", got[0] == 429 and 50 <= tried <= 56, "%d more after six or so, then %d" % (tried, got[0]))
    stranger = Viewer(9)
    got = stranger.ask("POST", "/v1/live/session", "pin=" + PIN)
    check("then a new address is not asked, whatever its PIN", got[0] == 429 and 1 <= int(got[2]["Retry-After"]) <= 60, (got[0], got[2]["Retry-After"]))
    check("and a friend who knew the PIN gets in", Viewer(1).join()[0] == 204)
    _, line, _, text = wait("the status counts the wrong PINs", 10, lambda s: int(s[1].get("wrong_pins", 0)) >= 55)
    saw = text

    holders = Holders()
    time.sleep(3)
    a, answers = look(), []
    began = time.monotonic()
    while time.monotonic() < began + 10:
        t = time.monotonic()
        try:
            code = Viewer(20).ask("GET", "/")[0]
        except (OSError, http.client.HTTPException) as e:
            code = repr(e)
        answers.append((code, time.monotonic() - t))
        time.sleep(0.5)
    b = look()
    holders.stop()
    good = [t for code, t in answers if code == 200 and t < 2]
    check("the eighty silent connections were real, and the daemon ended some to make room", holders.opened > 100 and holders.early > 20, "%d opened, %d ended early" % (holders.opened, holders.early))
    check("a new viewer still reaches the page", len(good) == len(answers), [x for x in answers if x[0] != 200 or x[1] >= 2][:3] or "%d of %d, at most %.2f s" % (len(good), len(answers), max(good)))
    check("and the one who watches goes on", b["at"] - a["at"] >= 8 and b["said"] == "", "%.1f s, %r" % (b["at"] - a["at"], b["said"]))
    # A short PIN, set by hand while somebody watches.
    r = cli("remote", "127.0.0.1:%d" % CONTROL, "live-lan", "set", "--pin-env", token=ADMIN, FREEMIX_LIVE_LAN_PIN="7305")
    check("a PIN of four digits is taken with a warning", r.returncode == 0 and "fewer than 6 digits" in r.stderr, r.stderr.strip()[-200:])
    until("the open page asks for the new PIN by itself", 20, lambda s: s.get("form") and s["said"] == "The PIN has changed. Enter the new one." and s["hidden"])
    time.sleep(5)
    line = status()[1]
    check("its old PIN is not sent again and counts as no guess", "wrong_pins" not in line and line.get("short_pin") == "true" and look()["said"].startswith("The PIN has changed"), line)
    old, other_pin = (Viewer(n).ask("POST", "/v1/live/session", "pin=" + pin) for n, pin in ((201, PIN), (202, "33333333")))
    check("a stranger hears the same of the old PIN as of any other", old[0] == 401 and old[:2] == other_pin[:2] and sorted(old[2].items()) == sorted(other_pin[2].items()), (old[:2], other_pin[:2]))
    wait("and both of them count", 10, lambda s: s[1].get("wrong_pins") == "2")
    first.type("7305")
    first.press("#watch")
    until("the new PIN shows the picture again", 30, lambda s: not s.get("hidden", True) and s["said"] == "" and s["at"] > 0)

    faults = [m for p in (first, other) for m in p.logs if m[0] != "network"] + [s for p in (first, other) for s in p.seen if "csp" in s]
    check("no script error and nothing against the page's own policy", not faults, faults[:3])
    cookies = [c for p in (first,) for c in p.call("Network.getCookies")["cookies"]]
    check("the browser holds a cookie that scripts cannot read", cookies and all(c["httpOnly"] and c["sameSite"] == "Strict" for c in cookies), [c["name"] for c in cookies])
    return tuple([friend] + [Known("%s=%s" % (c["name"], c["value"])) for c in cookies]), saw


bundle = WORK + "/show.freemix"
subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
os.makedirs(bundle + "/assets")
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=%d,noise=alls=40:allf=t" % (SECONDS + 150), "-c:v", "libx264", "-preset", "ultrafast",
                "-pix_fmt", "yuv420p", "-b:v", "6M", bundle + "/assets/noise.mp4"], check=True)
with open(bundle + "/project.json") as f:
    whole = json.load(f)
p = whole["project"]
next(i for i in p["inputs"] if i["id"]["value"] == 1)["kind"] = {"Media": {"asset_uri": "asset://noise.mp4"}}
p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
p["settings"]["video"]["dims"] = {"width": 640, "height": 360}
p["live_lan"] = {"enabled": True, "source": None, "max_viewers": PLACES, "pin": PIN or None}
if MODE == "page":
    next(i for i in p["inputs"] if i["id"]["value"] == 2)["kind"] = "Color"
with open(bundle + "/project.json", "w") as f:
    json.dump(whole, f)
held = [socket.socket() for _ in range(3)]
for s in held:
    s.bind(("127.0.0.1", 0))
HTTP, CONTROL, LAN = [s.getsockname()[1] for s in held]
for s in held:
    s.close()
log = open(WORK + "/log", "w")
daemon = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL, "--native-media", "--live-lan-listen", "127.0.0.1:%d" % LAN],
                          stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN))
try:
    _, line, rows, text = wait("LiveLAN goes live", 90, lambda s: s[1].get("state") == "live")
    watched, saw = {"rates": rates, "seats": seats, "page": page}[MODE](line, rows, text)
finally:
    stop.set()
    daemon.send_signal(signal.SIGTERM)
    try:
        code = daemon.wait(60)
    except subprocess.TimeoutExpired:
        daemon.kill()
        code = "killed"
check("the daemon ends cleanly", code == 0, code)
log.close()
said = saw + open(WORK + "/log").read()
secrets = [v.cookie.split("=")[1] for v in watched]
check("no status, answer or log line has a viewer's address or cookie, or the PIN", not re.search(r"127\.0\.[1-9]\.", said) and (not PIN or PIN not in said) and not any(s in said for s in secrets))
print("live_lan %s: all checks passed" % MODE)
