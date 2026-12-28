"""What twenty tablets with the Clocks page cost the show thread of the real freemixd.

Each asks over a connection of its own; half are operators, half graphics, and the clock runs. Those of one role share a
sign-in, as only the builds matter here. The time is the kernel's count of the show thread's processor time. It still moves by a
hundred ms a second on a busy machine, so none, twenty that share and twenty whose pages are each built are measured in
turn, three times, at five times the pace of a real page; the middle values count, and too much noise is no verdict.
usage: FM_BIN=... FM_WORK=... web_clocks_cost.py [PAGE]
"""
import http.client, json, re, statistics, sys, threading, time, urllib.parse
import web_daemon
from web_cdp import Failed

PAGE = sys.argv[1] if len(sys.argv) > 1 else "/clocks"
SPAN, CROWD, ROUNDS, PACE, FAST = 8, 20, 3, 0.5, 0.1
# A page with an offset is never copied, and the Clocks page has nothing to skip: the same page, built for each request.
SHARED, ALONE = PAGE + "?lang=en", PAGE + "?lang=en&offset=0"


class Show(web_daemon.Daemon):
    def make_title(self):
        self.agent("designs.create", {"title": str(self.title), "name": "Bug", "preset": "score_bug", "width": 1920, "height": 1080}, "edit")
        self.agent("clocks.create", {"clock": "7", "name": "Game", "kind": "count_down", "format": "ms", "preset_ms": 3600000}, "edit")
        made = next(c for c in self.agent("clocks.list", {})["clocks"] if str(c["clock"]) == "7")
        self.agent("clocks.start", {"clock": "7", "fingerprint": made["fingerprint"]}, "clocks")

    def stats(self):
        rows = json.loads(self.cli("remote", "127.0.0.1:%d" % self.control, "stats", "--json"))["rows"]
        return {r["metric"]: r.get("value") for r in rows}

    def show_thread(self):
        """Nanoseconds of processor time. The daemon's first thread is the one that runs the show."""
        return int(open("/proc/%d/task/%d/schedstat" % (self.child.pid, self.child.pid)).read().split()[0])


def sign_in(show, role):
    """The cookie of a new session. Graphics has no token: that role is a paired device."""
    link, home = show.connect(), "http://127.0.0.1:%d" % show.port
    link.request("GET", "/operator")
    first = link.getresponse()
    word = re.search(r"name='csrf' value='([0-9a-f]+)'", first.read().decode()).group(1)
    proof = {"token": show.keys[role]} if role in show.keys else {"code": show.ask("pair " + role)["code"], "name": "cost"}
    form = urllib.parse.urlencode(dict(proof, csrf=word, page=PAGE))
    link.request("POST", "/login", form, {"Cookie": first.getheader("Set-Cookie").split(";")[0], "Origin": home, "Content-Type": "application/x-www-form-urlencoded"})
    got = link.getresponse()
    got.read()
    link.close()
    if got.status != 303: raise Failed("the sign-in as %s answered %d" % (role, got.status))
    return next(v for k, v in got.getheaders() if k.lower() == "set-cookie" and v.startswith("__Host-freemix=")).split(";")[0]


class Tablet(threading.Thread):
    def __init__(self, show, jar, path, pace):
        super().__init__(daemon=True)
        self.link, self.ending, self.asked, self.slowest, self.bad, self.size = show.connect(), False, 0, 0.0, None, 0
        self.jar, self.path, self.pace = jar, path, pace

    def run(self):
        try:
            while not self.ending:
                began = time.monotonic()
                self.link.request("GET", self.path, headers={"Cookie": self.jar})
                got = self.link.getresponse()
                text = got.read()
                if got.status != 200 or b"id='desk'" not in text: raise OSError("answered %d without the page" % got.status)
                self.asked, self.size, self.slowest = self.asked + 1, len(text), max(self.slowest, time.monotonic() - began)
                time.sleep(max(0, self.pace - (time.monotonic() - began)))
        except (OSError, http.client.HTTPException) as why:
            self.bad = repr(why)


def look(show, count, path=SHARED, pace=PACE):
    """Processor time of the show thread in ms a second, the requests answered and the late frames, with `count` tablets."""
    crowd = [Tablet(show, jars[i % 2], path, pace) for i in range(count)]
    for one in crowd:
        one.start()
        time.sleep(pace / count)
    time.sleep(2)
    before, a, t, n = show.stats(), show.show_thread(), time.monotonic(), sum(c.asked for c in crowd)
    time.sleep(SPAN)
    ns, took, asked, after = show.show_thread() - a, time.monotonic() - t, sum(c.asked for c in crowd) - n, show.stats()
    for one in crowd: one.ending = True
    for one in crowd: one.join(10)
    bad = [c.bad for c in crowd if c.bad]
    if bad: raise Failed("%d tablets: %s" % (count, bad[0]))
    late = sum(after[k] - before[k] for k in ("show.late", "show.skipped"))
    print("  %2d tablets, %s: show thread %.1f ms a second (its own figure: %s permille), %.1f pages a second of %d bytes, slowest answer %.0f ms, frames late or left out %d" % (
        count, "a page every %.1f s%s" % (pace, ", each built" if path == ALONE else "") if count else "nobody asks", ns / 1e6 / took, after.get("cpu.show_thread"), asked / took, max([c.size for c in crowd] or [0]), 1000 * max([c.slowest for c in crowd] or [0]), late), flush=True)
    return ns / 1e6 / took, asked / took


show = Show("cost", tls=False)
try:
    jars = [sign_in(show, role) for role in ("operator", "graphics")]
    time.sleep(3)
    look(show, CROWD)
    none, shared, alone = [], [], []
    for _ in range(ROUNDS):
        none.append(look(show, 0)[0])
        shared.append(look(show, CROWD, SHARED, FAST))
        alone.append(look(show, CROWD, ALONE, FAST))
    base = statistics.median(none)
    spread = lambda values: max(values) - min(values)
    each = lambda rows: [(ms - base) / pages for ms, pages in rows]
    own, copied = statistics.median(each(alone)), statistics.median(each(shared))
    # How far one page's figure moves, by the idle rounds and by those of both crowds.
    noise = max(spread(none) / statistics.median(pages for _, pages in shared + alone), spread(each(alone)), spread(each(shared)))
    print("  nobody: %.1f ms a second; a page that is built: %.0f us; one of a crowd that shares: %.0f us; these move by up to %.0f us" % (base, 1000 * own, 1000 * copied, 1000 * noise), flush=True)
    print("  so twenty tablets at the pace of the real page, 40 pages a second: %.0f ms a second at most, %.0f while nothing changes" % (40 * own, 40 * copied), flush=True)
    # With less than this, a page that does not share could look like one that does.
    if own < 4 * noise:
        print("NO VERDICT: a built page costs %.0f us and the figures move by %.0f, which must be a quarter of it at most" % (1000 * own, 1000 * noise), flush=True)
        sys.exit(75)
    # At most 8 builds a second for two roles while nobody changes the show; without sharing each request is one.
    if copied > 0.6 * own: raise Failed("a page of the crowd costs %.0f us and one that is built %.0f: they do not share" % (1000 * copied, 1000 * own))
    print("PASS %d tablets share the builds of the page" % CROWD, flush=True)
finally:
    show.stop()
