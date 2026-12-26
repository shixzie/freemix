"""The cycles of browser_stuck.sh."""
import os, re, signal, struct, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

CYCLES = int(os.environ.get("BROWSER_CYCLES", "") or 200)
LOOK = float(os.environ.get("BROWSER_LOOK_SECONDS", "") or 1.2)
MOVING = "<!doctype html><body style='margin:0;background:#003'><div id=a style='width:200px;height:200px;background:#f00'></div><script>let n=0;(function f(){a.style.marginLeft=(n=(n+7)%900)+'px';requestAnimationFrame(f)})()</script>"
STILL = "<!doctype html><body style='margin:0;background:#003'>still"
SPIN = "<!doctype html><body style='background:#003'><script>setTimeout(()=>{for(;;);},300)</script>"


def never(*_):
    time.sleep(12)
    return 200, {}, STILL


class Host:
    """freemixd's side of one helper"""

    def __init__(self, number, url, rate=30, engine=""):
        env = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "FREEMIX_BROWSER_INPUT": str(number), "FREEMIX_BROWSER_SPACE": WORK + "/p", "FREEMIX_BROWSER_HOSTS": "127.0.0.1", "FREEMIX_BROWSER_MEMORY_MIB": "2048"}
        if engine:
            env["FREEMIX_BROWSER_ENGINE"] = engine
        self.p = subprocess.Popen([BIN + "/freemix-browser", "--freemix-browser-protocol=1"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(WORK + "/said%d" % number, "w"), env=env, cwd="/")
        self.begun, self.log, self.shows, self.shown_generation = time.monotonic(), [], None, 0
        self.number, self.url, self.rate, self.frames, self.reading, self.loads, self.ready = number, url, rate, 0, True, [], False
        threading.Thread(target=self.read, daemon=True).start()

    def send(self, kind, generation, body):
        try:
            self.p.stdin.write(struct.pack("<4sIQII", b"FMB1", kind, generation, len(body), 0) + body)
            self.p.stdin.flush()
        except (OSError, ValueError):
            pass

    def read(self):
        f = self.p.stdout
        try:
            while True:
                while not self.reading:
                    time.sleep(0.01)
                head = f.read(24)
                if len(head) < 24:
                    return
                _, kind, generation, size, _ = struct.unpack("<4sIQII", head)
                body = f.read(size)
                if len(self.log) < 40 and kind != 2 or self.frames < 2:
                    self.log.append((round(time.monotonic() - self.begun, 2), kind, generation, size))
                if kind == 1:
                    self.ready = True
                    self.send(1, 0, struct.pack("<6IQ", 1280, 720, self.rate, 1, 100, 5, self.number))
                    self.send(2, 1, self.url.encode())
                elif kind == 2:
                    self.frames += 1
                    self.shown_generation = generation
                    at = len(body) - 1280 * 720 * 4 + (700 * 1280 + 1200) * 4
                    self.shows = tuple(body[at:at + 4])
                elif kind == 4:
                    self.send(3, generation, body[:8] + struct.pack("<IIQ", 1, 0, 1 << 28))
                elif kind == 6:
                    self.loads.append(struct.unpack("<I", body[:4])[0])
        except (OSError, ValueError):
            pass

    def chromium(self):
        t = processes()
        return [p for p in below(t, self.p.pid) if p != self.p.pid and p in t], t

    def cpu(self):
        try:
            with open("/proc/%d/stat" % self.p.pid) as f:
                r = f.read().rsplit(") ", 1)[1].split()
            return (int(r[11]) + int(r[12])) / os.sysconf("SC_CLK_TCK"), r[0]
        except OSError:
            return None, "gone"


def set_look(h, zoom):
    h.send(1, 0, struct.pack("<6IQ", 1280, 720, h.rate, 1, zoom, 5, h.number))


def break_it(h, how):
    if how == "home":
        # What `browser INPUT home` does: the zoom goes back and the page loads again, at once.
        set_look(h, 200)
        time.sleep(0.4)
        set_look(h, 100)
        h.send(2, 2, h.url.encode())
        came = until(lambda: h.shown_generation == 2, 8, 0.02)
        if not came:
            print("NO PICTURE AFTER HOME: %s frames=%d loads=%s records=%s" % (h.shown_generation, h.frames, h.loads, h.log[-8:]), flush=True)
        homes.append(not came)
    if how == "renderer":
        ids, t = h.chromium()
        for p in ids:
            if "--type=renderer" in t[p][4]:
                try:
                    os.kill(p, signal.SIGKILL)
                except OSError:
                    pass
    elif how == "chromium":
        ids, t = h.chromium()
        for p in ids:
            if "--remote-debugging-pipe" in t[p][4] and "--type=" not in t[p][4]:
                os.kill(p, signal.SIGKILL)
    elif how == "stopped chromium":
        for p in h.chromium()[0]:
            os.kill(p, signal.SIGSTOP)
    elif how == "picture pipe":
        # The reading end goes, orders still come.
        h.reading = False
        fd = h.p.stdout.fileno()
        null = os.open("/dev/null", os.O_RDONLY)
        os.dup2(null, fd)
        os.close(null)
    elif how == "nobody reads":
        h.reading = False


# name: (page, what is done to it, whether the helper may go on, cores it may use then)
WAYS = [("moving page", "/moving", None, True, 1.3), ("still page", "/still", None, True, 0.12), ("page sent home while zoomed", "/still", "home", True, 0.12), ("page that never answers", "/never", None, True, 0.12), ("page that leaves for one that never answers", "/leaves", None, True, 1.3),
        ("Chromium that floods its messages", "/still", "flood", True, 0.35),
        ("endless loop", "/spin", None, True, 0.25), ("renderer killed mid-frame", "/moving", "renderer", True, 0.25), ("Chromium killed mid-frame", "/moving", "chromium", False, 0.25),
        ("Chromium stopped", "/moving", "stopped chromium", True, 0.25), ("picture pipe closed first", "/moving", "picture pipe", False, 0.25), ("nobody reads the pictures", "/moving", "nobody reads", True, 0.25)]


CHOSEN = [w for w in WAYS if not os.environ.get("BROWSER_CASES") or any(c in w[0] for c in os.environ["BROWSER_CASES"].split(","))]


def cycle(n, pages, rows, traces):
    name, path, how, stays, limit = CHOSEN[n % len(CHOSEN)]
    h = Host(1 + n, pages.url(path), engine=WORK + "/flood" if how == "flood" else "")
    try:
        good = until(lambda: h.ready, 20, 0.01)
        if path in ("/moving", "/still"):
            good = good and until(lambda: h.frames > (3 if path == "/moving" else 0), 20, 0.01)
        else:
            time.sleep(1)
        if not good:
            ids, t = h.chromium()
            print("LATE %s after %.1f s: ready=%s frames=%d loads=%s exit=%s records=%s said=%s processes=%s" % (name, time.monotonic() - h.begun, h.ready, h.frames, h.loads, h.p.poll(), h.log,
                  open(WORK + "/said%d" % h.number).read()[-300:], [t[p][4][:60].split(" --")[0] + (re.findall("--type=([a-z-]*)", t[p][4]) or [""])[0] for p in ids]), flush=True)
        if path in ("/moving", "/still"):
            # Every page here has this ground. A picture of the empty page before it has none.
            own_picture = until(lambda: h.shows == (0, 0, 51, 255), 8, 0.02)
            if not own_picture:
                print("OTHER PICTURE %s after %.1f s: %s frames=%d" % (name, time.monotonic() - h.begun, h.shows, h.frames), flush=True)
            strange.append((name, not own_picture))
        if how:
            break_it(h, how)
        time.sleep(0.3)
        ids, t = h.chromium()
        own = {p: t[p][1] for p in ids}
        a, _ = h.cpu()
        begin = time.monotonic()
        # Past the time after which a page whose scripts say nothing counts as hung.
        time.sleep(max(LOOK, 9) if path in ("/never", "/leaves") else LOOK)
        b, state = h.cpu()
        ids, t = h.chromium()
        others = sum(t[p][1] - own[p] for p in ids if p in own) / (time.monotonic() - begin)
        cores = (b - a) / (time.monotonic() - begin) if a is not None and b is not None and state != "Z" else 0
        if cores > limit and state not in ("gone", "Z"):
            r = subprocess.run(["timeout", "-s", "INT", "2", "strace", "-f", "-c", "-p", str(h.p.pid)], capture_output=True, text=True)
            s = subprocess.run(["timeout", "-s", "INT", "0.3", "strace", "-tt", "-p", str(h.p.pid)], capture_output=True, text=True)
            traces.append((name, round(cores, 2), r.stderr[:1500], s.stderr[:2500]))
        if stays and state in ("gone", "Z"):
            print("GONE %s after %.1f s: exit=%s records=%s said=%s" % (name, time.monotonic() - h.begun, h.p.poll(), h.log[-6:], open(WORK + "/said%d" % h.number).read()[-300:]), flush=True)
        row = [name, bool(good), cores, state not in ("gone", "Z"), stays, False, others]
        # The ordinary end.
        try:
            h.p.stdin.close()
        except OSError:
            pass
        for p in h.chromium()[0]:
            try:
                os.kill(p, signal.SIGCONT)
            except OSError:
                pass
        h.reading = True
        try:
            h.p.wait(6)
            row[5] = True
        except subprocess.TimeoutExpired:
            pass
        rows.append(row)
    finally:
        for p in [*h.chromium()[0], h.p.pid]:
            try:
                os.kill(p, signal.SIGKILL)
            except OSError:
                pass
        h.p.wait()


pages = Pages({"/moving": MOVING, "/still": STILL, "/spin": SPIN, "/never": never, "/leaves": MOVING + "<script>setTimeout(()=>location='/never',1500)</script>"})
os.makedirs(WORK + "/p", 0o700)
with open(WORK + "/flood", "w") as f:
    f.write("#!/bin/sh\n( while :; do echo 'a warning of a hundred bytes, again and again, as fast as a shell can write it to its errors' >&2 || exit; done ) &\nexec chromium \"$@\"\n")
os.chmod(WORK + "/flood", 0o755)
rows, traces, strange, homes, begin = [], [], [], [], time.time()
turns = iter(range(CYCLES))
lock = threading.Lock()


def worker():
    while True:
        with lock:
            n = next(turns, None)
        if n is None:
            return
        cycle(n, pages, rows, traces)


HANDS = int(os.environ.get("BROWSER_HANDS", "") or max(1, min(4, len(os.sched_getaffinity(0)) // 6)))
hands = [threading.Thread(target=worker) for _ in range(HANDS)]
[t.start() for t in hands]
[t.join() for t in hands]
for name, _, _, stays, limit in WAYS:
    own = [r for r in rows if r[0] == name]
    if not own:
        continue
    word = name.replace(" ", "_").replace(",", "")
    middle = lambda i: sorted(r[i] for r in own)[len(own) // 2]
    note(word + "_helper_cores", "%.3f,most=%.3f" % (middle(2), max(r[2] for r in own)))
    note(word + "_chromium_cores", "%.3f" % middle(6))
    check("%s, %d times: the helper never works for nothing" % (name, len(own)), all(r[2] <= limit for r in own), "most %.2f cores" % max(r[2] for r in own))
    check("%s: every start came as far as it should" % name, all(r[1] for r in own), sum(not r[1] for r in own))
    if stays:
        check("%s: the helper stays" % name, all(r[3] for r in own), sum(not r[3] for r in own))
    else:
        check("%s: the helper ends by itself" % name, not any(r[3] for r in own), sum(r[3] for r in own))
    check("%s: it ends when told" % name, all(r[5] for r in own), sum(not r[5] for r in own))
seen = set()
for t in [t for t in traces if not (t[0] in seen or seen.add(t[0]))][:4]:
    print("TRACE %s %.2f cores\n%s\n%s" % t)
note("not_their_own_picture", "%d_of_%d" % (sum(b for _, b in strange), len(strange)))
check("no page shows the picture of the page before it for good", not any(b for _, b in strange), sorted({n for n, b in strange if b}))
if homes:
    note("no_picture_after_home", "%d_of_%d" % (sum(homes), len(homes)))
    check("a page sent home shows again", not any(homes), sum(homes))
check("nothing is left running", not [1 for r in processes().values() if WORK + "/p" in r[4]])
note("cycles", len(rows))
note("seconds", "%d" % (time.time() - begin))
finish()
