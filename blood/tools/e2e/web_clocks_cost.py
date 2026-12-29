"""What a page of /guests and one of /clocks cost the show thread of the real freemixd, at eight guests and 64 inputs.

Twenty browsers ask, each over a connection of its own, at five times the pace of a real page, which asks twice a second; the
clock runs and the guests' own pages ask too. The time is the kernel's count of the show thread's processor time, beside rounds in
which nobody asks; the middle of three rounds counts. The show thread checks the sign-in and copies what the page shows for each
request. The text is the web worker's: one that nobody has asked for yet is written, and the same one again is reused. So half of
the rounds ask the same address, and half twelve in turn, more than the texts that the worker keeps and fewer than its frames.
Judged: the show thread's cost of a page. Only told: the worker's, and the daemon's own times of its dearest page in a second.
usage: FM_BIN=... FM_WORK=... web_clocks_cost.py [PAGE]...
"""
import http.client, itertools, json, os, re, secrets, statistics, sys, threading, time, urllib.parse
import web_daemon
from web_cdp import Failed

PAGES = sys.argv[1:] or ["/guests", "/clocks"]
# Guests need native media, which takes a show of up to 64 inputs. The demo has four, and a title is made below.
GUESTS, MORE_INPUTS = 8, 59
# The most that one page may cost the show thread, in ms, on an optimised daemon.
LIMIT = 2.0
REPORT = {"camera": "Ready", "microphone": "Ready", "speaker": "Ready", "audio_on": True, "video_on": True,
          "round_trip_ms": 40, "echo_loss_db10": 300, "jitter_ms": 7, "loss_permille": 12, "send_kbps": 900, "receive_kbps": 800}
SPAN, CROWD, ROUNDS, PACE, FAST, ADDRESSES = 8, 20, 3, 0.5, 0.1, 12


class Show(web_daemon.Daemon):
    # The daemon counts connections for each address, and all of these come from one computer.
    places = itertools.count(2)

    def __init__(self):
        super().__init__("cost", tls=True, media=("--native-media",))
        self.stop()
        self.link = None
        path = os.path.join(self.bundle, "project.json")
        with open(path) as f: whole = json.load(f)
        p = whole["project"]
        for rows, key in (("inputs", "id"), ("input_audio_strips", "input")):
            first = json.dumps(next(r for r in p[rows] if r[key]["value"] == 1))
            for n in range(MORE_INPUTS):
                one = json.loads(first)
                one[key] = {"value": 101 + n}
                if rows == "inputs": one.update(name="Extra picture %d" % (n + 1), kind="Color")
                p[rows].append(one)
        with open(path, "w") as f: json.dump(whole, f)
        self.media += ["--guest-voice", ",".join(str(101 + n) for n in range(GUESTS))]
        self.start()

    def own(self):
        return self.connect(("127.0.0.%d" % (2 + next(self.places) % 250), 0))

    def lobby(self, *words):
        return self.cli("remote", "127.0.0.1:%d" % self.control, *words)

    def make_title(self):
        self.agent("designs.create", {"title": str(self.title), "name": "Bug", "preset": "score_bug", "width": 1920, "height": 1080}, "edit")
        self.agent("clocks.create", {"clock": "7", "name": "Game", "kind": "count_down", "format": "ms", "preset_ms": 3600000}, "edit")
        made = next(c for c in self.agent("clocks.list", {})["clocks"] if str(c["clock"]) == "7")
        self.agent("clocks.start", {"clock": "7", "fingerprint": made["fingerprint"]}, "clocks")

    def stats(self):
        rows = json.loads(self.cli("remote", "127.0.0.1:%d" % self.control, "stats", "--json"))["rows"]
        return {r["metric"]: r.get("value") for r in rows}

    def threads(self):
        """Nanoseconds of processor time of each thread. The daemon's first one runs the show."""
        home, out = "/proc/%d/task" % self.child.pid, {}
        for one in os.listdir(home):
            try:
                with open("%s/%s/schedstat" % (home, one)) as f: out[int(one)] = int(f.read().split()[0])
            except OSError:
                pass
        return out

    def dearest(self, page):
        """The daemon's own times of the dearest page of the last second, in us, if it was this one."""
        rows = json.loads(self.cli("remote", "127.0.0.1:%d" % self.control, "stats", "--json"))["rows"]
        got = {r["metric"]: r["value"] for r in rows if r["metric"].startswith("web.page_") and r.get("subject") == page}
        return tuple(got[k] for k in ("web.page_show_us", "web.page_signin_us", "web.page_status_us")) if len(got) == 3 else None


def sign_in(show, role, page):
    """The cookie of a new session. Graphics has no token: that role is a paired device."""
    link, home = show.own(), "%s://127.0.0.1:%d" % ("https" if show.tls else "http", show.port)
    link.request("GET", "/operator")
    first = link.getresponse()
    word = re.search(r"name='csrf' value='([0-9a-f]+)'", first.read().decode()).group(1)
    proof = {"token": show.keys[role]} if role in show.keys else {"code": show.ask("pair " + role)["code"], "name": "cost"}
    form = urllib.parse.urlencode(dict(proof, csrf=word, page=page))
    link.request("POST", "/login", form, {"Cookie": first.getheader("Set-Cookie").split(";")[0], "Origin": home, "Content-Type": "application/x-www-form-urlencoded"})
    got = link.getresponse()
    got.read()
    link.close()
    if got.status != 303: raise Failed("the sign-in as %s answered %d" % (role, got.status))
    return next(v for k, v in got.getheaders() if k.lower() == "set-cookie" and v.startswith("__Host-freemix=")).split(";")[0]


class Guest(threading.Thread):
    """Asks once a second, like the guest's own page, over one connection."""

    def __init__(self, show, name):
        super().__init__(daemon=True)
        code = json.loads(show.lobby("guest", "invite", "name:" + name, "--json"))["invitation"]["code"]
        self.link, self.home, self.token, self.bad, self.cursor = show.own(), "https://127.0.0.1:%d" % show.port, None, None, 0
        seat = self.post("claim", {"code": code, "name": name, "key": secrets.token_hex(32)})
        self.token = seat["token"]
        self.epoch = self.post("link", {})["epoch"]
        self.act({"Report": {"report": REPORT}})
        show.lobby("guest", "admit", str(seat["guest"]), "mic")

    def post(self, path, body):
        head = {"Content-Type": "application/json", "Origin": self.home}
        if self.token: head["Authorization"] = "Bearer " + self.token
        self.link.request("POST", "/v1/guest/" + path, json.dumps(body), head)
        got = json.loads(self.link.getresponse().read())
        if got and "refusal" in got: raise Failed("a guest's %s: %s" % (path, got["refusal"]))
        return got

    def act(self, what):
        self.post("act", {"epoch": self.epoch, "act": what})

    def run(self):
        try:
            while True:
                got = self.post("poll", {"epoch": self.epoch, "after": self.cursor, "signals_after": 0})
                self.cursor = got["chat"]["cursor"]
                self.act({"Pong": {"probe": got["probe"]}})
                time.sleep(1)
        except (OSError, http.client.HTTPException, Failed) as why:
            self.bad = repr(why)


class Tablet(threading.Thread):
    def __init__(self, show, jar, path, pace):
        super().__init__(daemon=True)
        self.link, self.ending, self.asked, self.slowest, self.bad, self.size = show.own(), False, 0, 0.0, None, 0
        self.text = b""
        self.jar, self.path, self.pace = jar, path, pace

    def run(self):
        try:
            while not self.ending:
                began = time.monotonic()
                self.link.request("GET", self.path, headers={"Cookie": self.jar})
                got = self.link.getresponse()
                text = got.read()
                if got.status != 200 or b"id='desk'" not in text: raise OSError("answered %d without the page" % got.status)
                self.asked, self.size, self.slowest, self.text = self.asked + 1, len(text), max(self.slowest, time.monotonic() - began), text
                time.sleep(max(0, self.pace - (time.monotonic() - began)))
        except (OSError, http.client.HTTPException) as why:
            self.bad = repr(why)


def crowd_of(page, paths, pace):
    who = jars[page]
    crowd = [Tablet(show, who[i % len(who)], paths[i % len(paths)], pace) for i in range(CROWD)]
    for one in crowd:
        one.start()
        time.sleep(pace / CROWD)
    time.sleep(2)
    return crowd


def end(crowd, page):
    for one in crowd: one.ending = True
    for one in crowd: one.join(10)
    bad = [c.bad for c in crowd if c.bad]
    if bad: raise Failed("%d tablets: %s" % (CROWD, bad[0]))
    gone = [g.bad for g in guests if g.bad]
    if gone: raise Failed("%d of the guests are gone: %s" % (len(gone), gone[0]))
    if page == "/guests":
        cards, choices = crowd[0].text.count(b"data-op='guest-mic'"), crowd[0].text.count(b"value='input-")
        if cards != GUESTS or choices < GUESTS * MORE_INPUTS: raise Failed("the page has %d admitted guests and %d pictures to choose" % (cards, choices))


def look(page=None, paths=()):
    """What each thread uses in ms a second, and the pages answered in one."""
    crowd = crowd_of(page, paths, FAST) if page else []
    if not crowd: time.sleep(2)
    before, a, t, n = show.stats(), show.threads(), time.monotonic(), sum(c.asked for c in crowd)
    time.sleep(SPAN)
    b, took, asked, after = show.threads(), time.monotonic() - t, sum(c.asked for c in crowd) - n, show.stats()
    end(crowd, page) if crowd else None
    use = {k: (b[k] - a[k]) / 1e6 / took for k in b if k in a}
    late = sum(after[k] - before[k] for k in ("show.late", "show.skipped"))
    print("  %s: show thread %.1f ms a second, %.1f pages a second of %d bytes, slowest answer %.0f ms, frames late or left out %d" % (
        "%s, %d addresses" % (page, len(paths)) if page else "nobody asks", use[show.child.pid], asked / took,
        max([c.size for c in crowd] or [0]), 1000 * max([c.slowest for c in crowd] or [0]), late), flush=True)
    return use, asked / took


def price(rows, thread, base):
    """The cost of a page for this thread in ms: the middle of the rounds, and how far they lie apart."""
    each = [(use.get(thread, 0) - base) / pages for use, pages in rows]
    return statistics.median(each), max(each) - min(each)


show = Show()
guests = []
try:
    show.lobby("guest", "open")
    guests = [Guest(show, "Guest %d" % (n + 1)) for n in range(GUESTS)]
    for one in guests: one.start()
    # Graphics may not see the guests.
    jars = {page: [sign_in(show, role, page) for role in (("operator", "operator") if page == "/guests" else ("operator", "graphics"))] for page in PAGES}
    time.sleep(3)
    same = {page: [page + "?lang=en"] for page in PAGES}
    many = {page: ["%s?lang=en&offset=%d" % (page, n) for n in range(ADDRESSES)] for page in PAGES}
    for page in PAGES: look(page, same[page])
    idle, reused, written = [], {p: [] for p in PAGES}, {p: [] for p in PAGES}
    for _ in range(ROUNDS):
        idle.append(look()[0])
        for page in PAGES:
            reused[page].append(look(page, same[page]))
            written[page].append(look(page, many[page]))
    main = show.child.pid
    base = statistics.median(use[main] for use in idle)
    sway = max(use[main] for use in idle) - min(use[main] for use in idle)
    failed, unsure = [], []
    for page in PAGES:
        rows = reused[page] + written[page]
        cost, apart = price(rows, main, base)
        noise = max(apart, sway / statistics.median(pages for _, pages in rows))
        print("  %s costs the show thread %.0f us, a figure that moves by up to %.0f; three open pages ask six times a second: %.1f ms of it" % (page, 1000 * cost, 1000 * noise, 6 * cost), flush=True)
        # The web worker is the other thread that these pages make busy.
        rest = {t: statistics.median(use.get(t, 0) for use in idle) for t in rows[0][0] if t != main}
        worker = max(rest, key=lambda t: price(written[page], t, rest[t])[0])
        print("  INFO %s costs the web worker %.0f us when it writes the text and %.0f when it has it already, with TLS" % (
            page, 1000 * price(written[page], worker, rest[worker])[0], 1000 * price(reused[page], worker, rest[worker])[0]), flush=True)
        crowd, told = crowd_of(page, same[page], PACE), []
        for _ in range(SPAN):
            told.append(show.dearest(page))
            time.sleep(1)
        end(crowd, page)
        told = [one for one in told if one]
        if not told: raise Failed("the statistics have no times of %s, which %d browsers ask for" % (page, CROWD))
        print("  INFO the dearest %s of a second, by the daemon's own clock, middle of %d: %s us on the show thread, of that %s for the sign-in check and %s for the copy" % (
            (page, len(told)) + tuple("%.0f" % statistics.median(one[k] for one in told) for k in range(3))), flush=True)
        if cost - noise > LIMIT: failed.append("%s costs the show thread %.0f us" % (page, 1000 * cost))
        elif cost + noise > LIMIT: unsure.append("%s costs %.0f us and the figure moves by %.0f" % (page, 1000 * cost, 1000 * noise))
    if failed: raise Failed("%s, more than %.0f" % ("; ".join(failed), 1000 * LIMIT))
    if unsure:
        print("NO VERDICT: %s; the limit is %.0f" % ("; ".join(unsure), 1000 * LIMIT), flush=True)
        sys.exit(75)
    print("PASS %s cost the show thread less than %.0f us each, with %d guests and %d more inputs" % (" and ".join(PAGES), 1000 * LIMIT, GUESTS, MORE_INPUTS), flush=True)
finally:
    show.stop()
