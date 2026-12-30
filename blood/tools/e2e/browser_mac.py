"""The rows of browser_mac.sh."""
import os, signal, subprocess, sys, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

MOVING = "<!doctype html><style>body{margin:0;background:#0000ff}i{position:absolute;top:400px;width:200px;height:200px;background:#fff;animation:m 2s linear infinite}@keyframes m{to{transform:translateX(1700px)}}</style><i></i>"
STILL = "<!doctype html><body style='margin:0;background:#00ff00'>"
# Half black, half white: the edge lies at half the width of the page, whatever its layout does.
LINES = "<!doctype html><body style='margin:0;background:#fff;font:40px monospace'><script>document.body.append('word '.repeat(400));fetch('/say?w='+innerWidth);addEventListener('resize',()=>fetch('/say?w='+innerWidth))</script>"
GREEDY = "<!doctype html><body style='background:#f00'><script>const k=[];setInterval(()=>{for(let i=0;i<8;i++)k.push(new Uint8Array(33554432).fill(1))},50)</script>"


def table():
    """pid -> (parent, CPU seconds, resident MiB, command)"""
    out = {}
    for line in subprocess.run(["ps", "-axo", "pid=,ppid=,time=,rss=,command="], capture_output=True, text=True).stdout.splitlines():
        pid, parent, spent, size, words = line.split(None, 4)
        seconds = 0.0
        for part in spent.replace("-", ":").split(":"):
            seconds = seconds * 60 + float(part)
        out[int(pid)] = (int(parent), seconds, int(size) / 1024, words)
    return out


def helpers():
    return sorted(p for p, r in table().items() if r[3].startswith(BIN + "/freemix-browser"))


def contents():
    return {p: r[2] for p, r in table().items() if "WebKit.WebContent" in r[3]}


others = set(contents())
pages = Pages({"/moving": MOVING, "/still": STILL, "/lines": LINES, "/greedy": GREEDY, "/say": "ok"})

# Rows 1 and 2.
for name, most in (("moving", 0.5), ("still", 0.03)):
    where, take = {3: pages.url("/" + name)}, "%s/%s.mp4" % (WORK, name)
    d = Daemon(bundle(name, where), where, "--record-program", take)
    check("%s page: it plays" % name, d.live(3), d.feed(3))
    d.cut(3)
    time.sleep(2)
    d.do("/api/record/start")
    before, begun = table(), time.monotonic()
    time.sleep(30)
    after, spent = table(), time.monotonic() - begun
    d.do("/api/record/stop")
    cores = sum(after[p][1] - before[p][1] for p in helpers() if p in before) / spent
    check("%s page: the helper uses at most %.2f cores" % (name, most), cores <= most, "%.3f" % cores)
    until(lambda: os.path.exists(take), 20)
    time.sleep(2)
    if name == "moving":
        raw = subprocess.run(["ffmpeg", "-v", "error", "-i", whole_film(take), "-vf", "scale=1920:1080,crop=1920:1:0:500,format=gray", "-f", "rawvideo", "-"], capture_output=True).stdout
        rows = [raw[i:i + 1920] for i in range(0, len(raw) - 1919, 1920)]
        stands = sum(1 for a, b in zip(rows, rows[1:]) if sum(abs(x - y) for x, y in zip(a[::4], b[::4])) < 200)
        check("moving page: at most 1 of 100 pictures repeats the one before", len(rows) > 850 and stands <= len(rows) / 100, "%d of %d" % (stands, len(rows)))
    check("%s page: SIGTERM ends the daemon" % name, d.stop() == 0)
    check("%s page: neither helper nor Web Content is left after 5 s" % name, until(lambda: not helpers() and not set(contents()) - others, 5), (helpers(), set(contents()) - others))

# Row 3.
where = {3: pages.url("/lines")}
d = Daemon(bundle("zoom", where), where)
check("zoom: the page plays", d.live(3), d.feed(3))
for percent in (50, 200):
    code, _, err = d.page(3, "zoom", str(percent))
    check("zoom %d is taken" % percent, code == 0, err)
    time.sleep(2)
widths = [a[0].split("=")[1] for a in pages.seen("/say")]
note("page_widths_at_100_50_200", ",".join(widths))
print("EXPECTED FAILURE zoom: the page is laid out anew at every zoom" if len(set(widths)) > 1 else "BETTER THAN EXPECTED zoom: the page keeps its layout")
check("zoom: SIGTERM ends the daemon", d.stop() == 0)

# Row 4. Stopped by this script at 6 GiB, for the Mac's sake.
where = {3: pages.url("/moving"), 4: pages.url("/greedy")}
d = Daemon(bundle("greedy", where), where, "--browser-memory", "1024")
check("memory: the calm page plays", d.live(3), d.feed(3))
d.cut(3)
most, faults, begun = 0, set(), time.monotonic()
while time.monotonic() - begun < 60 and most < 6144:
    most = max([most] + [m for p, m in contents().items() if p not in others])
    faults.add(d.feed(4).get("fault"))
    time.sleep(0.2)
note("greedy_most_mib", "%d" % most)
note("greedy_faults", ",".join(sorted(map(str, faults))))
print("EXPECTED FAILURE memory: one page took %d MiB with a limit of 1024" % most if most > 1536 else "BETTER THAN EXPECTED memory: at most %d MiB" % most)
check("memory: the page on air never stopped", d.feed(3).get("state") == "playing" and d.feed(3).get("reconnects") == 0, d.feed(3))
check("memory: SIGTERM ends the daemon", d.stop() == 0)
finish()
