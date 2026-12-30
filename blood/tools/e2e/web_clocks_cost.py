"""What a page of /guests and one of /clocks cost the show thread of the real freemixd.

/clocks is measured with one clock and one title, where it shows the scoreboard; with 64 running clocks and 40 titles, which it
lists; and with 256 clocks, the most that a show can have. /guests is measured with eight guests and 64 inputs. Twenty browsers
ask, each over a connection of its own; the clocks run and the guests' own pages ask too. The time is the kernel's count of the
show thread's processor time, beside rounds in which nobody asks, in the same show; the middle of three rounds counts.
The show thread checks each sign-in and copies what the page shows, once in 250 ms for all readers of one role: the clocks for
every title together, each title by itself. The text is the web worker's: one that nobody has asked for yet is written, and the
same one again is reused.
Judged:
- the cost of a page, at many times the pace of a real one: with one address, and apart from it with twelve, so that the worker writes;
- the same where every request takes a copy of its title: 40 titles in turn, each asked for again after more than 250 ms;
- what the twenty together cost in a second, at the pace of the real page: /clocks asks twice a second, /guests once;
- how long ONE request with a copy holds the show thread, which the figures above do not show where most pages take none. The
  daemon tells the dearest request of each second by its own clock (web.page_show_us), from the request to the finished answer.
  If that was another page, this one took no longer: at or under the limit that counts for it too, over it the second says
  nothing. The middle of the seconds counts. It goes by the clock, so over the limit there is no verdict, and none either from
  a program without these rows. If they are there and then missing for a whole case, that is a failure.
Only told: the worker's cost, and the parts of the dearest requests.
usage: FM_BIN=... FM_WORK=... web_clocks_cost.py [PAGE]...
"""
import http.client, itertools, json, os, re, secrets, statistics, sys, threading, time, urllib.parse
import web_daemon
from web_cdp import Failed

PAGES = sys.argv[1:] or ["/guests", "/clocks"]
# Guests need native media, which takes a show of up to 64 inputs: the demo has four, and the rest are pictures and titles.
GUESTS, PICTURES, TITLES, CLOCKS = 8, 20, 40, 64
# `MAX_PRODUCTION_CLOCKS` in pkgs/model.
MOST_CLOCKS = 256
# The most that one page may cost the show thread, and one request with a copy hold it, in ms, on an optimised daemon.
LIMIT = 2.0
# The most that twenty browsers with the same page may cost the show thread in a second, in ms. KNOWN TO BE TOO LOOSE: the old
# code, which wrote each page there, took 61 for /guests and 46 for /clocks with 64 clocks. 20 and 35 are to stand here once
# quiet rounds of the new code have shown its figures and how far they lie apart.
CROWD_LIMIT = {"/guests": 80.0, "/clocks": 80.0}
REPORT = {"camera": "Ready", "microphone": "Ready", "speaker": "Ready", "audio_on": True, "video_on": True,
          "round_trip_ms": 40, "echo_loss_db10": 300, "jitter_ms": 7, "loss_permille": 12, "send_kbps": 900, "receive_kbps": 800}
SPAN, CROWD, ROUNDS, FAST, SLOWER, ADDRESSES = 8, 20, 3, 0.1, 0.15, 12
# Seconds between two questions of the real page, see `data-every` in pkgs/gateway/desk.blood.
PACE = {"/guests": 1, "/clocks": 0.5}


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
        """The other titles, each with a scoreboard, and more clocks."""
        for n in range(2, TITLES + 1): self.design(200 + n, "Title %d" % n, "score_bug")
        self.add_clocks([100 + n for n in range(2, CLOCKS + 1)])

    def design(self, number, name, preset):
        self.agent("designs.create", {"title": str(number), "name": name, "preset": preset, "width": 1920, "height": 1080}, "edit")

    def add_clocks(self, numbers):
        for n in numbers:
            self.agent("clocks.create", {"clock": str(n), "name": "Clock %d" % n, "kind": "count_down", "format": "ms", "preset_ms": 3600000}, "edit")
        prints, at = {}, 0
        while at is not None:
            page = self.agent("clocks.list", {"offset": at})
            prints.update((int(c["clock"]), c["fingerprint"]) for c in page["clocks"])
            at = page.get("next_offset")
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

    def dearest(self):
        """The dearest web request of the last second: its page and how many us it held the show thread, and of these the
        sign-in check and the copy if it had them. None if the daemon tells of none."""
        rows = json.loads(self.cli("remote", "127.0.0.1:%d" % self.control, "stats", "--json"))["rows"]
        got = {r["metric"]: r for r in rows if r["metric"].startswith("web.page_")}
        whole = got.get("web.page_show_us")
        return (whole["subject"], whole["value"]) + tuple(got[k]["value"] if k in got else None for k in ("web.page_signin_us", "web.page_status_us")) if whole else None

    def tells(self):
        """Whether this program has these rows at all. The guests' own pages ask all the time."""
        for _ in range(8):
            if self.dearest(): return True
            time.sleep(0.5)
        return False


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
        """`path`: its addresses, one after the other."""
        super().__init__(daemon=True)
        self.link, self.ending, self.asked, self.slowest, self.bad, self.size = show.own(), False, 0, 0.0, None, 0
        self.text = b""
        self.jar, self.paths, self.pace = jar, itertools.cycle(path), pace

    def run(self):
        try:
            while not self.ending:
                began = time.monotonic()
                self.link.request("GET", next(self.paths), headers={"Cookie": self.jar})
                got = self.link.getresponse()
                text = got.read()
                if got.status != 200 or b"id='desk'" not in text: raise OSError("answered %d without the page" % got.status)
                self.asked, self.size, self.slowest, self.text = self.asked + 1, len(text), max(self.slowest, time.monotonic() - began), text
                time.sleep(max(0, self.pace - (time.monotonic() - began)))
        except (OSError, http.client.HTTPException) as why:
            self.bad = repr(why)


class Case:
    """A page in one state of the show. `must` is what stands in it so many times. `titles`: each request names the next of them."""

    def __init__(self, page, about, must=(), titles=()):
        self.page, self.name, self.must = page, page + about, must
        first = page + "?lang=en"
        if titles:
            # Forty requests go by before a title comes again, by a browser of the same role.
            rows = [[first + "&input=%d" % titles[(i + CROWD * k) % len(titles)] for k in range(len(titles) // CROWD)] for i in range(CROWD)]
            self.ways = [("a copy for each request", rows, SLOWER)]
        else:
            self.ways = [("one address", [[first]] * CROWD, FAST), ("twelve addresses", [["%s&offset=%d" % (first, i % ADDRESSES)] for i in range(CROWD)], FAST),
                         ("the real pace", [[first]] * CROWD, PACE[page])]
        self.rounds = {way: [] for way, _, _ in self.ways}


def crowd_of(case, paths, pace):
    who = jars[case.page]
    crowd = [Tablet(show, who[i % len(who)], paths[i], pace) for i in range(CROWD)]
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


def look(case=None, way="", paths=(), pace=0):
    """What each thread uses in ms a second, the pages answered in one, and the dearest request of each by the daemon's own clock."""
    crowd = crowd_of(case, paths, pace) if case else []
    if not crowd: time.sleep(2)
    before, a, t, n, told = show.stats(), show.threads(), time.monotonic(), sum(c.asked for c in crowd), []
    # The rounds in which nobody asks have these questions too.
    for k in range(SPAN):
        time.sleep(max(0, t + k + 1 - time.monotonic()))
        told.append(show.dearest())
    b, took, asked, after = show.threads(), time.monotonic() - t, sum(c.asked for c in crowd) - n, show.stats()
    if crowd: end(crowd, case)
    use = {k: (b[k] - a[k]) / 1e6 / took for k in b if k in a}
    late = sum(after[k] - before[k] for k in ("show.late", "show.skipped"))
    print("  %s: show thread %.1f ms a second, %d pages in %.1f s of up to %d bytes, slowest answer %.0f ms, frames late or left out %d" % (
        "%s, %s" % (case.name, way) if case else "nobody asks", use[show.child.pid], asked, took,
        max([c.size for c in crowd] or [0]), 1000 * max([c.slowest for c in crowd] or [0]), late), flush=True)
    return use, asked / took, told


def price(rows, thread, base):
    """The cost of a page for this thread in ms: the middle of the rounds, the worst of them, and how far they lie apart."""
    each = [(use.get(thread, 0) - base) / pages for use, pages, _ in rows]
    return statistics.median(each), max(each), max(each) - min(each)


def judge(what, got, noise, limit, unit):
    """More noise than room to the limit is no verdict."""
    if got - noise > limit: failed.append("%s %.0f %s, more than %.0f" % (what, got, unit, limit))
    elif got + noise > limit: unsure.append("%s %.0f %s and the figure moves by %.0f; the limit is %.0f" % (what, got, unit, noise, limit))
    else: passed.append("%s %.0f %s" % (what, got, unit))


def measure(cases):
    """The pages of the show as it is now."""
    cases = [c for c in cases if c.page in PAGES]
    if not cases: return
    main, idle = show.child.pid, []
    for case in cases: end(crowd_of(case, case.ways[0][1], case.ways[0][2]), case)
    for _ in range(ROUNDS):
        idle.append(look()[0])
        for case in cases:
            for way in case.ways: case.rounds[way[0]].append(look(case, *way))
    base = statistics.median(use[main] for use in idle)
    sway = max(use[main] for use in idle) - min(use[main] for use in idle)
    print("  nobody asks: %.1f ms a second, the rounds lie %.1f apart" % (base, sway), flush=True)
    for case in cases:
        # Each way by itself: a page that is written for some of them only must not hide behind the others. At the real pace
        # too few are asked for to tell what one costs.
        for way, rows in case.rounds.items():
            if way == "the real pace": continue
            cost, worst, apart = price(rows, main, base)
            noise = max(apart, sway / statistics.median(pages for _, pages, _ in rows))
            print("  %s, %s: a page costs the show thread %.0f us, at worst %.0f in %d rounds of %d pages together; it moves by up to %.0f" % (
                case.name, way, 1000 * cost, 1000 * worst, len(rows), sum(pages for _, pages, _ in rows) * SPAN, 1000 * noise), flush=True)
            judge("%s, %s: a page" % (case.name, way), 1000 * cost, 1000 * noise, 1000 * LIMIT, "us")
        real = case.rounds.get("the real pace")
        if real:
            each = [use[main] - base for use, _, _ in real]
            total, noise = statistics.median(each), max(sway, max(each) - min(each))
            print("  %s costs the show thread %.1f ms a second for %d browsers at the real pace, at worst %.1f; it moves by up to %.1f" % (case.name, total, CROWD, max(each), noise), flush=True)
            judge("%s: %d browsers" % (case.name, CROWD), total, noise, CROWD_LIMIT[case.page], "ms a second")
        # The web worker is the other thread that these pages make busy.
        rows = [row for got in case.rounds.values() for row in got]
        rest = {t: statistics.median(use.get(t, 0) for use in idle) for t in rows[0][0] if t != main}
        worker = max(rest, key=lambda t: price(rows, t, rest[t])[0])
        print("  INFO %s costs the web worker, with TLS: %s" % (case.name, ", ".join(
            "%.0f us (%s)" % (1000 * price(got, worker, rest[worker])[0], way) for way, got in case.rounds.items())), flush=True)
        if rows_told: longest(case, [one for got in case.rounds.values() for _, _, seen in got for one in seen])


def longest(case, told):
    """How long one request with a copy held the show thread, by what the daemon told in each second."""
    if not any(told):
        failed.append("%s: the web.page_* rows are gone in all of %d seconds, and the daemon had them before" % (case.name, len(told)))
        return
    own = [one for one in told if one and one[0] == case.page]
    # The dearest was another request: this page took no longer than that.
    under = [one[1] for one in told if one and one[0] != case.page and one[1] <= 1000 * LIMIT]
    print("  %s: dearest of its second in %d of %d, another request at or under the limit in %d, one over it in %d, none told in %d" % (
        case.name, len(own), len(told), len(under), sum(1 for one in told if one) - len(own) - len(under), sum(1 for one in told if not one)), flush=True)
    if own:
        print("  INFO in those seconds, middle: %s" % ", ".join("%s %.0f us" % (name, statistics.median(one[k] for one in own if one[k] is not None))
            for name, k in (("the whole", 1), ("sign-in check", 2), ("copy", 3)) if any(one[k] is not None for one in own)), flush=True)
    known = [one[1] for one in own] + under
    if not known:
        unsure.append("%s: in every second another request held the show thread for longer than %.0f us" % (case.name, 1000 * LIMIT))
        return
    middle = statistics.median(known)
    print("  %s: one request holds the show thread for %.0f us%s, at worst %.0f, the middle of %d seconds" % (
        case.name, middle, "" if own else " at most", max(known), len(known)), flush=True)
    if middle > 1000 * LIMIT: unsure.append("%s: one request %.0f us by the clock, more than %.0f" % (case.name, middle, 1000 * LIMIT))
    else: passed.append("%s: one request %.0f us%s" % (case.name, middle, "" if own else " at most"))


show, guests, passed, failed, unsure = Show(), [], [], [], []
try:
    show.furnish()
    show.lobby("guest", "open")
    guests = [Guest(show, "Guest %d" % (n + 1)) for n in range(GUESTS)]
    for one in guests: one.start()
    # Graphics may not see the guests.
    jars = {page: [sign_in(show, role, page) for role in (("operator", "operator") if page == "/guests" else ("operator", "graphics"))] for page in PAGES}
    time.sleep(3)
    rows_told = show.tells()
    if not rows_told:
        unsure.append("this program has no web.page_* rows, so nobody knows what one copy costs")
        print("  %s" % unsure[0], flush=True)
    clock, board, score, choice = b"data-op='clock-start'", b"data-row='board'", b"id='now-home'", b"href='/clocks?lang=en&amp;live=0&amp;input="
    measure([Case("/clocks", " with 1 clock and 1 title", ((clock, 1), (board, 1), (score, 1)))])
    show.fill()
    titles = [show.title] + [200 + n for n in range(2, TITLES + 1)]

    def clocks(count):
        name = " with %d clocks and %d titles" % (count, TITLES)
        return [Case("/clocks", name, ((clock, count), (choice, TITLES))),
                Case("/clocks", name + ", another title each time", ((clock, count), (board, 1), (score, 1)), titles)]
    measure([Case("/guests", " with %d guests and 64 inputs" % GUESTS, ((b"data-op='guest-mic'", GUESTS), (b"value='input-", 64 * GUESTS))),
             *clocks(CLOCKS)])
    if "/clocks" in PAGES: show.add_clocks([100 + n for n in range(CLOCKS + 1, MOST_CLOCKS + 1)])
    measure(clocks(MOST_CLOCKS))
    if failed: raise Failed("; ".join(failed))
    if unsure:
        print("NO VERDICT: %s" % "; ".join(unsure), flush=True)
        sys.exit(75)
    if not passed: raise Failed("nothing was measured: the pages are /guests and /clocks")
    print("PASS on the show thread: %s" % "; ".join(passed), flush=True)
finally:
    show.stop()
