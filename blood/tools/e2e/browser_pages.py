"""The pages of browser_pages.sh."""
import os, signal, subprocess, sys, threading, time
from program_film import whole_film

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

RATE = int(os.environ.get("BROWSER_RATE", "") or 30)
SECONDS = int(os.environ.get("BROWSER_SECONDS", "") or 30)
BOARD = """<!doctype html><style>html,body{margin:0;background:transparent;font-family:sans-serif;color:#fff}#b{position:absolute;left:60px;top:900px;display:flex;font-size:54px}
#b div{padding:12px 28px;background:rgba(10,20,80,.8)}#t{font-variant-numeric:tabular-nums}@keyframes p{50%{opacity:.4}}#l{animation:p 1s infinite;background:rgba(200,0,0,.9)!important}</style>
<div id=b><div>HOME</div><div id=h>0</div><div id=a>0</div><div>AWAY</div><div id=t></div><div id=l>LIVE</div></div><script>const s=Date.now();setInterval(()=>{const d=Date.now()-s;t.textContent=(d/1000).toFixed(1);h.textContent=Math.floor(d/7000);a.textContent=Math.floor(d/11000)},100)</script>"""
own = Pages({"/board": BOARD})
# name: address, whether it is scrolled all the time
PAGES = {
    "news": ("https://www.bbc.com/news", False), "video": ("https://www.w3.org/2010/05/video/mediaevents.html", False), "autoplay": ("https://coverr.co/", False),
    "webgl": ("https://webglsamples.org/aquarium/aquarium.html", False), "scrolling": ("https://en.wikipedia.org/wiki/Television", True),
    "fonts_and_animation": ("https://animate.style/", False), "overlay": (own.url("/board"), False),
}
CHOSEN = os.environ.get("BROWSER_PAGES", "").split() or list(PAGES)
# A white box that takes 60 steps a second along a black bar at the lower edge, drawn over any page by the operator's CSS.
MARK = """html::before{content:'';position:fixed;left:0;top:1064px;width:960px;height:16px;background:#000;z-index:2147483646}
html::after{content:'';position:fixed;left:0;top:1064px;width:16px;height:16px;background:#fff;z-index:2147483647;animation:fmmark 1s steps(60) infinite}
@keyframes fmmark{from{transform:translateX(0)}to{transform:translateX(960px)}}"""
# What each page may use besides its own host. Anything else stays blocked, as in a show.
HOSTS = {"news": "*.bbc.com *.bbc.co.uk *.bbci.co.uk *.bbc.net.uk bbc.com", "video": "*.w3.org media.w3.org", "autoplay": "*.coverr.co cdn.coverr.co",
         "webgl": "*.webglsamples.org", "scrolling": "*.wikipedia.org *.wikimedia.org", "fonts_and_animation": "*.googleapis.com *.gstatic.com *.animate.style"}


def show(names):
    where = {i + 1: PAGES[n][0] for i, n in enumerate(names)}
    path = bundle("pages%d" % Daemon.count, {**where}, RATE)
    css = WORK + "/mark.css"
    open(css, "w").write(MARK)
    words = []
    for i, n in where.items():
        words += ["--browser-css", "%d=%s" % (i, css)]
        for t in HOSTS.get(names[i - 1], "").split():
            words += ["--browser-allow-host", "%d=%s" % (i, t)]
    return path, where, words


def steps(path):
    """How far the mark went between recorded pictures, in 60ths of a second"""
    p = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "crop=960:8:0:1068,scale=60:1:flags=area,format=gray", "-f", "rawvideo", "-"], capture_output=True).stdout
    at = []
    for i in range(0, len(p) - 59, 60):
        row = p[i:i + 60]
        at.append(row.index(max(row)) if max(row) > 150 and sorted(row)[-4] < 120 else None)
    got = [(b - a) % 60 for a, b in zip(at, at[1:]) if a is not None and b is not None]
    return at, got


def usage(d, number, before, after, spent):
    e = engine(number, after)
    if not e:
        return "no process"
    group = [p for p in below(after, e[0]) if p in after]
    cpu = lambda ids: sum(after[p][1] - before[p][1] for p in ids if p in before) / spent
    mib = sum(after[p][2] for p in group) + max(after[p][3] for p in group)
    return "helper_cores=%.2f chromium_cores=%.2f daemon_cores=%.2f memory_mib=%d" % (cpu([e[0]]), cpu([p for p in group if p != e[0]]), cpu([d.p.pid]), mib)


def scroll(d, number, stop):
    while not stop.is_set():
        d.page(number, "scroll", "0", "120")
        time.sleep(0.05)


def alone(name):
    path, where, words = show([name])
    take = WORK + "/page%d.mp4" % Daemon.count
    d = Daemon(path, where, "--record-program", take, *words, options="private,interactive" if name == "overlay" else "interactive")
    begun, stop = time.time(), threading.Event()
    try:
        first = until(lambda: d.feed(1).get("state") == "playing", 40, 0.02)
        took = time.time() - begun
        if not first:
            print("PAGE %s rate=%d no picture: %s" % (name, RATE, {k: d.feed(1).get(k) for k in ("state", "fault")}), flush=True)
            return
        time.sleep(6)  # Input 1 is on Program from the start.
        if PAGES[name][1]:
            threading.Thread(target=scroll, args=(d, 1, stop), daemon=True).start()
        d.do("/api/record/start")
        before, t = processes(), time.time()
        time.sleep(SECONDS)
        after, spent = processes(), time.time() - t
        d.do("/api/record/stop")
        stop.set()
        row = d.feed(1)
        look = d.fetch("/api/monitor/program")
        if look:
            open("%s/look-%s-%d.jpg" % (WORK, name, RATE), "wb").write(look)
        until(lambda: os.path.exists(take), 20)
        code = d.stop()
        at, moved = steps(whole_film(take))
        want = 60 // RATE
        seen = [m for m in moved if m < 50]
        print("PAGE %s rate=%d first_picture_s=%.1f recorded=%d marked=%d repeats=%d missed=%d page_pictures_per_s=%.1f %s faults=%s reconnects=%s dropped=%s daemon_exit=%s" % (
            name, RATE, took, len(at), sum(a is not None for a in at), seen.count(0), sum(m // want - 1 for m in seen if m > want), sum(m > 0 for m in seen) / max(1, len(moved)) * RATE,
            usage(d, 1, before, after, spent), row.get("fault"), row.get("reconnects"), row.get("dropped"), code), flush=True)
        check("%s: the daemon ends as it should" % name, code == 0, code)
    finally:
        stop.set()
        d.stop(signal.SIGKILL, 5)


def together(names):
    path, where, words = show(names)
    d = Daemon(path, where, *words, options=lambda n: "private" if where[n].startswith("http://127") else "interactive")
    try:
        time.sleep(20)
        for minute in range(SECONDS // 60 + 1):
            before = processes()
            time.sleep(5)
            after = processes()
            for i, n in enumerate(names):
                row = d.feed(i + 1)
                if minute in (0, 1, 5) or minute == SECONDS // 60:
                    print("MEMORY %s minute=%d %s state=%s fault=%s reconnects=%s" % (n, minute, usage(d, i + 1, before, after, 5), row.get("state"), row.get("fault"), row.get("reconnects")), flush=True)
            if minute < SECONDS // 60:
                time.sleep(55)
        check("the daemon ends as it should", d.stop() == 0)
    finally:
        d.stop(signal.SIGKILL, 5)


if os.environ.get("BROWSER_TOGETHER") == "1":
    together(CHOSEN)
else:
    for n in CHOSEN:
        alone(n)
finish()
