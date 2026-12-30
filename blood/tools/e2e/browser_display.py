"""The cases of browser_display.sh."""
import os, signal, sys, time
from program_film import whole_film

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

BITS = 24
# The time in 30ths of a second as boxes, over plain colours, and a button.
MOVING = """<!doctype html><style>html,body{margin:0;overflow:hidden}i{position:absolute;top:0;width:80px;height:80px}
#s{position:absolute;left:200px;top:400px;width:300px;height:300px;background:#ff0000}#g{position:absolute;left:600px;top:400px;width:300px;height:300px;background:#00ff00}
#b{position:absolute;left:1000px;top:400px;width:300px;height:300px;background:#0000ff}</style><div id=s></div><div id=g></div><div id=b></div><script>
b.onmousedown=()=>b.style.background='#ffff00';
const r=[...Array(%d)].map((_,n)=>{const e=document.createElement('i');e.style.left=n*80+'px';document.body.append(e);return e});
function f(){const n=Math.floor(Date.now()*30/1000)%%(1<<%d);r.forEach((e,i)=>e.style.background=(n>>i)&1?'#fff':'#000');requestAnimationFrame(f)}f()</script>""" % (BITS, BITS)
STILL = "<!doctype html><body style='margin:0;background:#ff8000'>"
CLEAR = "<!doctype html><body style='margin:0;background:transparent'><div style='width:500px;height:500px;background:#00ff00'></div>"


def way(d, number):
    """How the page is seen, and why, as an agent reads it"""
    rows, _ = d.agent("browser.list", {})
    rows = rows.get("data", rows).get("pages", [])
    return next(((r["display"], r["display_reason"]) for r in rows if r["input"] == str(number)), None)


def colours(d):
    return near(d.pixel(350, 550), (255, 0, 0)) and near(d.pixel(750, 550), (0, 255, 0)) and near(d.pixel(1600, 900), (255, 255, 255))


def steps(path):
    """(pictures, those without a readable time, changes of the time a second, the longest rest in pictures)"""
    rows = [r[0] for r in decode(path)]
    good = [r for r in rows if r is not None]
    rests, now = [], 0
    for a, b in zip(good, good[1:]):
        now = 0 if a != b else now + 1
        rests.append(now)
    return len(rows), len(rows) - len(good), sum(a != b for a, b in zip(good, good[1:])) * 30 / max(len(good), 1), max(rests, default=0) + 1


def record(d, take, seconds):
    d.do("/api/record/start")
    before, begun = processes(), time.time()
    time.sleep(seconds)
    after, spent = processes(), time.time() - begun
    d.do("/api/record/stop")
    ours = engine(3, after)
    cores = sum(after[p][1] - before[p][1] for p in below(after, ours[0]) if p in before) / spent
    return cores


def case_ways():
    pages = Pages({"/moving": MOVING, "/still": STILL, "/clear": CLEAR})
    where = {3: pages.url("/moving"), 4: pages.url("/still"), 2: pages.url("/clear")}
    take = WORK + "/ways.mp4"
    d = Daemon(bundle("ways", where), where, "--record-program", take, options=lambda n: "interactive,private" + ("" if n == 2 else ",opaque"))
    try:
        for n in where:
            check("input %d shows its page" % n, d.live(n), d.feed(n))
        check("a page that may be transparent is captured, and says why", way(d, 2) == ("capture", "transparent"), way(d, 2))
        check("an opaque page is captured at first", way(d, 3) in (("capture", "trial"), ("own", "as_fast")), way(d, 3))
        d.cut(3)
        # Over the change from one way to the other, and well after it.
        record(d, take, 12)
        check("then its own display takes over", until(lambda: way(d, 3) == ("own", "as_fast"), 15), way(d, 3))
        check("a page at rest too", until(lambda: way(d, 4) == ("own", "as_fast"), 15), way(d, 4))
        check("Chromium runs with a window, in its sandbox", "--headless" not in processes()[engine(3)[1]][4] and engine(3)[2], engine(3))
        check("and headless for the page that may be transparent", "--headless=new" in processes()[engine(2)[1]][4])
        check("colours and white ground are the page's", until(lambda: colours(d), 5), [d.pixel(350, 550), d.pixel(750, 550), d.pixel(1600, 900)])
        until(lambda: os.path.exists(take), 20)
        time.sleep(1)
        total, blind, rate, rest = steps(whole_film(take))
        note("change_of_way", "pictures=%d,unreadable=%d,rate=%.2f,longest_rest=%d" % (total, blind, rate, rest))
        check("the change of way is not seen: no picture is torn, black or late", total > 330 and blind == 0 and rest <= 5, (total, blind, rate, rest))
        code, _, err = d.page(3, "click", "1100", "500")
        check("a click lands where the operator sees the button", code == 0 and until(lambda: near(d.pixel(1100, 600), (255, 255, 0)), 5), (err, d.pixel(1100, 600)))
        d.page(3, "zoom", "200")
        check("zoom draws the page larger from its top left corner", until(lambda: near(d.pixel(700, 1000), (255, 0, 0)) and near(d.pixel(1500, 1000), (0, 255, 0)), 10), (d.pixel(700, 1000), d.pixel(1500, 1000)))
        d.page(3, "zoom", "100")
        check("and back", until(lambda: colours(d), 10))
        d.cut(4)
        check("the page at rest is on Program", until(lambda: near(d.pixel(900, 500), (255, 128, 0)), 10), d.pixel(900, 500))
        d.page(4, "reload")
        time.sleep(3)
        check("and again after it loaded anew", d.feed(4).get("state") == "playing" and near(d.pixel(900, 500), (255, 128, 0)), (d.feed(4), d.pixel(900, 500)))
        d.cut(3)
        own = engine(3)
        for pin in ("capture", "own", "capture", "auto"):
            code, out, err = d.page(3, "display", pin)
            want = {"capture": [("capture", "pinned")], "own": [("own", "pinned")], "auto": [("own", "as_fast")]}[pin]
            check("display %s" % pin, code == 0 and until(lambda: way(d, 3) in want, 12), (err, way(d, 3)))
            check("the page itself runs on, and shows", engine(3) and engine(3)[0] == own[0] and until(lambda: colours(d), 5), engine(3))
        code, out, err = d.page(2, "display", "own")
        check("a page that may be transparent refuses it", code != 0 and "opaque" in err, err)
        check("SIGTERM ends the daemon", d.stop() == 0)
        check("no process is left", until(lambda: not engine(3) and not engine(4), 5))
    finally:
        d.stop(signal.SIGKILL, 5)


def case_rate():
    """Both ways of one page on this machine: pictures that change a second, and what they cost"""
    pages = Pages({"/moving": MOVING})
    where = {3: pages.url("/moving")}
    for pin in ("capture", "own"):
        take = WORK + "/rate_%s.mp4" % pin
        d = Daemon(bundle("rate_" + pin, where), where, "--record-program", take, options="private,opaque,display=" + pin)
        try:
            check("%s: the page plays" % pin, d.live(3), d.feed(3))
            check("%s: as pinned at launch" % pin, until(lambda: way(d, 3) == (pin, "pinned"), 10), way(d, 3))
            d.cut(3)
            time.sleep(3)
            cores = record(d, take, 20)
            check("%s: SIGTERM ends the daemon" % pin, d.stop() == 0)
        finally:
            d.stop(signal.SIGKILL, 5)
        total, blind, rate, rest = steps(whole_film(take))
        note(pin, "pictures=%d,unreadable=%d,rate=%.2f,longest_rest=%d,cores=%.2f" % (total, blind, rate, rest, cores))
        check("%s: every picture is whole and the page moves" % pin, blind == 0 and rate > 25 and rest <= 4, (total, blind, rate, rest))


def case_broken():
    """A Chromium that does not run with a window: the page comes all the same, and says why it is captured"""
    real = next(p for p in ("/usr/lib/chromium/chromium", "/usr/lib64/chromium-browser/chromium-browser", "/usr/bin/chromium") if os.path.exists(p))
    fake = WORK + "/engine.sh"
    with open(fake, "w") as f:
        f.write('#!/bin/sh\ncase "$*" in *ozone-platform=wayland*) exit 1;; esac\nexec %s "$@"\n' % real)
    os.chmod(fake, 0o755)
    pages = Pages({"/still": STILL})
    where = {3: pages.url("/still")}
    d = Daemon(bundle("broken", where), where, "--browser-engine", fake, options="private,opaque")
    try:
        check("the page plays without a display", d.live(3, 40), d.feed(3))
        check("and says that the display failed", way(d, 3) == ("capture", "failed"), way(d, 3))
        check("after one start too many", d.feed(3).get("reconnects") == 1, d.feed(3))
        check("SIGTERM ends the daemon", d.stop() == 0)
    finally:
        d.stop(signal.SIGKILL, 5)


begin = time.time()
for name in os.environ.get("BROWSER_CASES", "").split() or ["ways", "rate", "broken"]:
    globals()["case_" + name]()
note("seconds", "%d" % (time.time() - begin))
finish()
