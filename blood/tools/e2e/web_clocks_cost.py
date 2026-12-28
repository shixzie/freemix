"""What tablets with the Clocks page cost the show thread of the real freemixd: none, one and twenty.

Each asks for the page every 0.5 s over a connection of its own, as its script does; half are operators, half
graphics, and the clock runs. Those of one role share a sign-in, as only the builds matter here. The time is the kernel's count for the show thread, so the machine's load is not in it.
usage: FM_BIN=... FM_WORK=... web_clocks_cost.py [PAGE]
"""
import http.client, json, re, sys, threading, time, urllib.parse
import web_daemon
from web_cdp import Failed

PAGE = sys.argv[1] if len(sys.argv) > 1 else "/clocks"
SPAN, CROWD = 15, 20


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
    def __init__(self, show, jar):
        super().__init__(daemon=True)
        self.link, self.ending, self.asked, self.slowest, self.bad, self.size = show.connect(), False, 0, 0.0, None, 0
        self.jar = jar

    def run(self):
        try:
            while not self.ending:
                began = time.monotonic()
                self.link.request("GET", PAGE + "?lang=en", headers={"Cookie": self.jar})
                got = self.link.getresponse()
                text = got.read()
                if got.status != 200 or b"id='desk'" not in text: raise OSError("answered %d without the page" % got.status)
                self.asked, self.size, self.slowest = self.asked + 1, len(text), max(self.slowest, time.monotonic() - began)
                time.sleep(max(0, 0.5 - (time.monotonic() - began)))
        except (OSError, http.client.HTTPException) as why:
            self.bad = repr(why)


def look(show, count):
    """Processor time of the show thread in ms a second, the requests answered and the late frames, with `count` tablets."""
    crowd = [Tablet(show, jars[i % 2]) for i in range(count)]
    for one in crowd:
        one.start()
        time.sleep(0.5 / count)
    time.sleep(3)
    before, a, t, n = show.stats(), show.show_thread(), time.monotonic(), sum(c.asked for c in crowd)
    time.sleep(SPAN)
    ns, took, asked, after = show.show_thread() - a, time.monotonic() - t, sum(c.asked for c in crowd) - n, show.stats()
    for one in crowd: one.ending = True
    for one in crowd: one.join(10)
    bad = [c.bad for c in crowd if c.bad]
    if bad: raise Failed("%d tablets: %s" % (count, bad[0]))
    late = sum(after[k] - before[k] for k in ("show.late", "show.skipped"))
    print("  %2d tablets: show thread %.1f ms a second (its own figure: %s permille), %.1f pages a second of %d bytes, slowest answer %.0f ms, frames late or left out %d" % (
        count, ns / 1e6 / took, after.get("cpu.show_thread"), asked / took, max([c.size for c in crowd] or [0]), 1000 * max([c.slowest for c in crowd] or [0]), late), flush=True)
    return ns / 1e6 / took, asked / took


show = Show("cost", tls=False)
try:
    jars = [sign_in(show, role) for role in ("operator", "graphics")]
    time.sleep(3)
    idle, _ = look(show, 0)
    one, few = look(show, 1)
    many, all_of_them = look(show, CROWD)
    again, _ = look(show, 0)
    base = (idle + again) / 2
    print("  a page asked for by one tablet: %.0f us; by %d: %.0f us" % (1000 * (one - base) / few, CROWD, 1000 * (many - base) / all_of_them), flush=True)
    if all_of_them < CROWD * 1.5: raise Failed("only %.1f pages a second reached %d tablets" % (all_of_them, CROWD))
    # Nobody changes the show here, so two roles at most four times a second are 8 builds; without the sharing it would be 40.
    # Every change of the show ends the copies: while one follows another, as when a fader moves, it is up to 40 again.
    if many - base > 0.6 * CROWD * (one - base): raise Failed("%d tablets cost %.1f ms a second, one costs %.1f: they do not share" % (CROWD, many - base, one - base))
    print("PASS %d tablets cost the show thread %.1f ms a second, one costs %.1f" % (CROWD, many - base, one - base), flush=True)
finally:
    show.stop()
