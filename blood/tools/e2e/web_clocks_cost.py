"""What a page of /guests and one of /clocks cost the show thread of the real freemixd.

/clocks is measured with one clock and one title, where it shows the scoreboard, and then with 64 running clocks and 40 titles:
once where it lists the titles and once with a chosen one. /guests is measured there too, with eight guests and 64 inputs.
Twenty browsers ask, each over a connection of its own, at five times the pace of a real page, which asks twice a second; the
clocks run and the guests' own pages ask too. The time is the kernel's count of the show thread's processor time, beside rounds in
which nobody asks, in the same show; the middle of the rounds counts. The show thread checks the sign-in and copies what the page
shows for each request. The text is the web worker's: one that nobody has asked for yet is written, and the same one again is
reused. So half of the rounds ask the same address, and half twelve in turn, more than the texts that the worker keeps and fewer
than its frames. Judged: the show thread's cost of a page. Only told: the worker's, and the daemon's own times of its dearest page
in a second.
usage: FM_BIN=... FM_WORK=... web_clocks_cost.py [PAGE]...
"""
import http.client, itertools, json, os, re, secrets, statistics, sys, threading, time, urllib.parse
import web_daemon
from web_cdp import Failed

PAGES = sys.argv[1:] or ["/guests", "/clocks"]
# Guests need native media, which takes a show of up to 64 inputs: the demo has four, and the rest are pictures and titles.
GUESTS, PICTURES, TITLES, CLOCKS = 8, 20, 40, 64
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

    def start(self):
        """Nobody else can stop a daemon that does not get ready."""
        try:
            super().start()
        except BaseException:
            if hasattr(self, "child"): self.kill()
            raise

    def make_title(self):
        """`furnish` does it, where the daemon is stopped if it fails."""

    def furnish(self):
        """One title with a scoreboard, one clock, and the inputs of the guests."""
        self.design(self.title, "Bug", "score_bug")
        self.add_clocks([7])
        self.stop()
        self.link = None
        path = os.path.join(self.bundle, "project.json")
        with open(path) as f: whole = json.load(f)
        p = whole["project"]
        for rows, key in (("inputs", "id"), ("input_audio_strips", "input")):
            first = json.dumps(next(r for r in p[rows] if r[key]["value"] == 1))
            for n in range(PICTURES):
                one = json.loads(first)
                one[key] = {"value": 101 + n}
                if rows == "inputs": one.update(name="Extra picture %d" % (n + 1), kind="Color")
                p[rows].append(one)
        with open(path, "w") as f: json.dump(whole, f)
        self.media += ["--guest-voice", ",".join(str(101 + n) for n in range(GUESTS))]
        self.start()

    def fill(self):
        """The other titles and clocks."""
        for n in range(2, TITLES + 1): self.design(200 + n, "Title %d" % n, "lower_third")
        self.add_clocks([100 + n for n in range(2, CLOCKS + 1)])

    def design(self, number, name, preset):
        self.agent("designs.create", {"title": str(number), "name": name, "preset": preset, "width": 1920, "height": 1080}, "edit")

    def add_clocks(self, numbers):
        for n in numbers:
            self.agent("clocks.create", {"clock": str(n), "name": "Clock %d" % n, "kind": "count_down", "format": "ms", "preset_ms": 3600000}, "edit")
        prints = {int(c["clock"]): c["fingerprint"] for c in self.agent("clocks.list", {})["clocks"]}
        for n in numbers: self.agent("clocks.start", {"clock": str(n), "fingerprint": prints[n]}, "clocks")

    def own(self):
        return self.connect(("127.0.0.%d" % (2 + next(self.places) % 250), 0))

    def lobby(self, *words):
        return self.cli("remote", "127.0.0.1:%d" % self.control, *words)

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


class Case:
    """A page in one state of the show. `must` is what stands in it so many times."""

    def __init__(self, page, about, more="", must=()):
        self.page, self.name, self.must = page, page + about, must
        self.same = [page + "?lang=en" + more]
        self.many = ["%s&offset=%d" % (self.same[0], n) for n in range(ADDRESSES)]
        self.reused, self.written = [], []


def crowd_of(case, paths, pace):
    who = jars[case.page]
    crowd = [Tablet(show, who[i % len(who)], paths[i % len(paths)], pace) for i in range(CROWD)]
    for one in crowd:
        one.start()
        time.sleep(pace / CROWD)
    time.sleep(2)
    return crowd


def end(crowd, case):
    for one in crowd: one.ending = True
    for one in crowd: one.join(10)
    bad = [c.bad for c in crowd if c.bad]
    if bad: raise Failed("%d tablets: %s" % (CROWD, bad[0]))
    gone = [g.bad for g in guests if g.bad]
    if gone: raise Failed("%d of the guests are gone: %s" % (len(gone), gone[0]))
    for mark, times in case.must:
        got = crowd[0].text.count(mark)
        if got != times: raise Failed("%s has %r %d times, not %d: %r" % (case.name, mark.decode(), got, times, crowd[0].text.partition(b"id='desk'")[2][:900].decode()))


def look(case=None, paths=()):
    """What each thread uses in ms a second, and the pages answered in one."""
    crowd = crowd_of(case, paths, FAST) if case else []
    if not crowd: time.sleep(2)
    before, a, t, n = show.stats(), show.threads(), time.monotonic(), sum(c.asked for c in crowd)
    time.sleep(SPAN)
    b, took, asked, after = show.threads(), time.monotonic() - t, sum(c.asked for c in crowd) - n, show.stats()
    if crowd: end(crowd, case)
    use = {k: (b[k] - a[k]) / 1e6 / took for k in b if k in a}
    late = sum(after[k] - before[k] for k in ("show.late", "show.skipped"))
    print("  %s: show thread %.1f ms a second, %.1f pages a second of %d bytes, slowest answer %.0f ms, frames late or left out %d" % (
        "%s, addresses: %d" % (case.name, len(paths)) if case else "nobody asks", use[show.child.pid], asked / took,
        max([c.size for c in crowd] or [0]), 1000 * max([c.slowest for c in crowd] or [0]), late), flush=True)
    return use, asked / took


def price(rows, thread, base):
    """The cost of a page for this thread in ms: the middle of the rounds, and how far they lie apart."""
    each = [(use.get(thread, 0) - base) / pages for use, pages in rows]
    return statistics.median(each), max(each) - min(each)


def measure(cases):
    """The pages of the show as it is now."""
    cases = [c for c in cases if c.page in PAGES]
    if not cases: return
    main, idle = show.child.pid, []
    for case in cases: end(crowd_of(case, case.same, FAST), case)
    for _ in range(ROUNDS):
        idle.append(look()[0])
        for case in cases:
            case.reused.append(look(case, case.same))
            case.written.append(look(case, case.many))
    base = statistics.median(use[main] for use in idle)
    sway = max(use[main] for use in idle) - min(use[main] for use in idle)
    for case in cases:
        rows = case.reused + case.written
        cost, apart = price(rows, main, base)
        noise = max(apart, sway / statistics.median(pages for _, pages in rows))
        print("  %s costs the show thread %.0f us, a figure that moves by up to %.0f; three open pages ask six times a second: %.1f ms of it" % (case.name, 1000 * cost, 1000 * noise, 6 * cost), flush=True)
        # The web worker is the other thread that these pages make busy.
        rest = {t: statistics.median(use.get(t, 0) for use in idle) for t in rows[0][0] if t != main}
        worker = max(rest, key=lambda t: price(case.written, t, rest[t])[0])
        print("  INFO %s costs the web worker %.0f us when it writes the text and %.0f when it has it already, with TLS" % (
            case.name, 1000 * price(case.written, worker, rest[worker])[0], 1000 * price(case.reused, worker, rest[worker])[0]), flush=True)
        crowd, told = crowd_of(case, case.same, PACE), []
        for _ in range(SPAN):
            told.append(show.dearest(case.page))
            time.sleep(1)
        end(crowd, case)
        told = [one for one in told if one]
        # Another request can be the dearest of every second, and then these times are not known.
        print("  INFO the dearest %s of a second, by the daemon's own clock: %s" % (case.name, "%s us on the show thread, of that %s for the sign-in check and %s for the copy, middle of %d" % (
            tuple("%.0f" % statistics.median(one[k] for one in told) for k in range(3)) + (len(told),)) if told else "not seen in %d s" % SPAN), flush=True)
        if cost - noise > LIMIT: failed.append("%s costs the show thread %.0f us" % (case.name, 1000 * cost))
        elif cost + noise > LIMIT: unsure.append("%s costs %.0f us and the figure moves by %.0f" % (case.name, 1000 * cost, 1000 * noise))
        else: passed.append(case.name)


show, guests, passed, failed, unsure = Show(), [], [], [], []
try:
    show.furnish()
    show.lobby("guest", "open")
    guests = [Guest(show, "Guest %d" % (n + 1)) for n in range(GUESTS)]
    for one in guests: one.start()
    # Graphics may not see the guests.
    jars = {page: [sign_in(show, role, page) for role in (("operator", "operator") if page == "/guests" else ("operator", "graphics"))] for page in PAGES}
    time.sleep(3)
    clock, board, choice = b"data-op='clock-start'", b"data-row='board'", b"href='/clocks?lang=en&amp;live=0&amp;input="
    measure([Case("/clocks", " with 1 clock and 1 title", must=((clock, 1), (board, 1)))])
    show.fill()
    full = " with %d clocks and %d titles" % (CLOCKS, TITLES)
    measure([Case("/guests", " with %d guests and 64 inputs" % GUESTS, must=((b"data-op='guest-mic'", GUESTS), (b"value='input-", 64 * GUESTS))),
             Case("/clocks", full, must=((clock, CLOCKS), (choice, TITLES))),
             Case("/clocks", full + ", one chosen", "&input=%d" % show.title, ((clock, CLOCKS), (board, 1)))])
    if failed: raise Failed("%s, more than %.0f" % ("; ".join(failed), 1000 * LIMIT))
    if unsure:
        print("NO VERDICT: %s; the limit is %.0f" % ("; ".join(unsure), 1000 * LIMIT), flush=True)
        sys.exit(75)
    if not passed: raise Failed("nothing was measured: the pages are /guests and /clocks")
    print("PASS each costs the show thread less than %.0f us: %s" % (1000 * LIMIT, "; ".join(passed)), flush=True)
finally:
    show.stop()
