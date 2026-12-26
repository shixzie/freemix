"""The cases of browser_input.sh."""
import os, shutil, signal, subprocess, sys, threading, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *

BITS = 24
# The time in 30ths of a second as black and white boxes, over a half red square
# and nothing else. The rest of the page is transparent.
COUNTER = """<!doctype html><style>html,body{margin:0;background:transparent;overflow:hidden}i{position:absolute;top:0;width:80px;height:80px}
#s{position:absolute;left:200px;top:400px;width:300px;height:300px;background:rgba(255,0,0,.5)}</style><div id=s></div><script>
const b=[...Array(%d)].map((_,n)=>{const e=document.createElement('i');e.style.left=n*80+'px';document.body.append(e);return e});
function f(){const n=Math.floor(Date.now()*30/1000)%%(1<<%d);b.forEach((e,i)=>e.style.background=(n>>i)&1?'#fff':'#000');requestAnimationFrame(f)}f()</script>""" % (BITS, BITS)
FORM = """<!doctype html><style>body{margin:0;background:#202020}input{position:absolute;left:100px;top:100px;width:600px;height:60px;font-size:30px}
button{position:absolute;left:100px;top:300px;width:400px;height:200px;background:#ff0000;border:0}#e{position:absolute;left:100px;top:600px;height:100px;width:0;background:#00ff00}</style>
<input id=t><button id=b></button><div id=e></div><script>let n=0;
b.onmousedown=()=>{b.style.background=['#0000ff','#ff0000'][n++%2]};
t.oninput=()=>{e.style.width=t.value.length*50+'px';fetch('/typed?'+encodeURIComponent(t.value))};
t.onkeydown=k=>{if(k.key=='Enter')fetch('/entered')}</script>"""


def fetches(targets):
    rows = ",".join("[%r,%r]" % (n, u) for n, u in targets.items())
    return """<!doctype html><body style="margin:0;background:#000"><script>const T=[%s];
const wait=(p)=>Promise.race([p,new Promise((_,no)=>setTimeout(()=>no('late'),6000))]);
const say=(n,r)=>fetch('/result?'+n+'='+r);
(async()=>{for(const [n,u] of T){let r='blocked';
 if(u.startsWith('ws')){r=await wait(new Promise((ok,no)=>{const w=new WebSocket(u);w.onopen=()=>ok('OPEN');w.onerror=()=>no('x')})).catch(()=>'blocked')}
 else if(n.startsWith('frame')){const f=document.createElement('iframe');f.src=u;document.body.append(f);await new Promise(k=>setTimeout(k,700));f.remove();r='tried'}
 else if(n.startsWith('image')){r=await wait(new Promise((ok,no)=>{const i=new Image;i.onload=()=>ok('OPEN');i.onerror=()=>no('x');i.src=u})).catch(()=>'blocked')}
 else r=await wait(fetch(u,{mode:'no-cors'})).then(()=>'OPEN').catch(()=>'blocked');
 await say(n,r)}
 await say('rtc',typeof RTCPeerConnection);await say('popup',window.open('/popup')?'OPEN':'blocked');
 await say('worker',await wait(new Promise((ok,no)=>{const w=new Worker(URL.createObjectURL(new Blob([`fetch('${T[0][1]}',{mode:'no-cors'}).then(()=>postMessage('OPEN')).catch(()=>postMessage('blocked'))`])));w.onmessage=e=>ok(e.data)})).catch(()=>'blocked'));
 await say('done',1)
 // Going there itself must leave the page as it is.
 location=T[0][1]
})()</script>""" % rows


LOOP = "<!doctype html><body style='margin:0;background:#00ff00'><script>setTimeout(()=>{for(;;);},4000)</script>"
HOG = "<!doctype html><body style='margin:0;background:#00ff00'><script>const k=[];setTimeout(()=>setInterval(()=>{if(k.length<60){const a=new Uint8Array(1e8);for(let i=0;i<a.length;i+=4096)a[i]=1;k.push(a)}},100),3000)</script>"
CALM = "<!doctype html><body style='margin:0;background:#0000ff'>"


def visits(first):
    return lambda earlier, _: first if earlier == 0 else CALM


def cookie(earlier, request):
    return 200, {} if request.headers.get("Cookie") else {"Set-Cookie": "who=me%d; Max-Age=86400" % earlier}, CALM


def decode(path):
    """Program's counter in each recorded frame, with a few pixels beside it"""
    size = W * H * 3
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], stdout=subprocess.PIPE)
    out = []
    while True:
        raw = p.stdout.read(size)
        if len(raw) < size:
            break
        at = lambda x, y: tuple(raw[(y * W + x) * 3:(y * W + x) * 3 + 3])
        bits = [at(n * 80 + 40, 40)[1] for n in range(BITS)]
        good = all(v < 60 or v > 195 for v in bits)
        out.append((sum((v > 128) << i for i, v in enumerate(bits)) if good else None, at(350, 550), at(350, 900)))
    p.wait()
    return out


def case_show():
    canary = Canary()
    pages = Pages({"/counter": COUNTER, "/form": FORM, "/typed": "ok", "/entered": "ok", "/result": "ok", "/popup": "POPUP"})
    where = {3: pages.url("/counter"), 4: pages.url("/form"), 2: pages.url("/fetch")}
    path = bundle("show%d" % Daemon.count, where)
    take = WORK + "/take%d.mp4" % Daemon.count
    d = Daemon(path, where, "--record-program", take)
    pages.bodies["/fetch"] = fetches({
        "canary": "http://127.0.0.1:%d/" % canary.port, "control": "http://127.0.0.1:%d/" % d.control, "web": "http://127.0.0.1:%d/api/status" % d.http,
        "file": "file:///etc/passwd", "local": "http://localhost:%d/" % canary.port, "linklocal": "http://169.254.169.254/", "lan": "http://10.0.0.1/",
        "socket": "ws://127.0.0.1:%d/" % canary.port, "image": "http://127.0.0.1:%d/a.png" % canary.port, "frame": "http://127.0.0.1:%d/frame" % canary.port,
        "own": pages.url("/typed?own"),
    })
    try:
        for number in (3, 4):
            check("input %d shows its page" % number, d.live(number), d.feed(number))
        # The counter over the camera stand-in.
        base = until(lambda: d.pixel(350, 900), 10)
        d.do("/api/overlays", channel=1, source=3, active=True, duration_ms=100)
        check("the page lies over the camera", until(lambda: (d.pixel(1000, 40) or (0, 0, 0))[0] in range(0, 256) and near(d.pixel(350, 900), base) and not near(d.pixel(350, 550), base), 10),
              (base, d.pixel(350, 550), d.pixel(350, 900)))
        time.sleep(1)
        table = processes()
        ours = engine(3, table)
        check("the page's process is Chromium's, under its sandbox", ours and ours[2] and all("Seccomp:\t2" in open("/proc/%d/status" % p).read() for p in ours[2]), ours)
        check("Chromium has no TCP debugging port and no --no-sandbox", ours and "--remote-debugging-port" not in table[ours[1]][4] and "--no-sandbox" not in table[ours[1]][4])
        d.do("/api/record/start")
        begin, before = time.time(), processes()
        time.sleep(10)
        after, spent = processes(), time.time() - begin
        d.do("/api/record/stop")
        group = [p for p in below(after, ours[0]) if p in before]
        note("cpu_helper_cores", "%.2f" % ((after[ours[0]][1] - before[ours[0]][1]) / spent))
        note("cpu_chromium_cores", "%.2f" % (sum(after[p][1] - before[p][1] for p in group if p != ours[0]) / spent))
        note("daemon_cores", "%.2f" % ((after[d.p.pid][1] - before[d.p.pid][1]) / spent))
        note("memory_mib", "%d" % (sum(after[p][2] for p in group) + max(after[p][3] for p in group)))
        note("dropped", d.feed(3).get("dropped"))
        until(lambda: os.path.exists(take), 20)
        time.sleep(2)

        # Clicks and typing: first the CLI, then an agent.
        d.do("/api/overlays", channel=1, source=3, active=False, duration_ms=100)
        d.cut(4)
        check("the form is on Program", until(lambda: near(d.pixel(300, 400), (255, 0, 0)), 10), d.pixel(300, 400))
        waits = []
        for n in range(8):
            want = (0, 0, 255) if n % 2 == 0 else (255, 0, 0)
            start = time.time()
            code, out, err = d.page(4, "click", "300", "400")
            sent = time.time()
            good = until(lambda: near(d.pixel(300, 400), want), 5, 0.002)
            waits.append(((time.time() - start) * 1000, (time.time() - sent) * 1000))
            if code or not good:
                break
            time.sleep(0.2)
        check("a click through the CLI changes the button on Program, eight times", code == 0 and good and len(waits) == 8, err)
        whole = sorted(w[0] for w in waits)
        note("click_to_program_ms_median", "%d" % whole[len(whole) // 2])
        note("click_to_program_ms_worst", "%d" % whole[-1])
        note("after_receipt_ms_median", "%d" % sorted(w[1] for w in waits)[len(waits) // 2])
        d.page(4, "click", "300", "130")
        code, out, err = d.page(4, "type", typed="Hello page")
        check("typed text reaches the page and shows", code == 0 and until(lambda: near(d.pixel(590, 650), (0, 255, 0)) and not near(d.pixel(620, 650), (0, 255, 0))), (err, d.pixel(590, 650)))
        check("the page got exactly the text", pages.seen("/typed")[-1][0] == "/typed?Hello%20page", pages.seen("/typed")[-1:])
        d.page(4, "key", "Enter")
        check("a key press reaches the page", until(lambda: pages.seen("/entered"), 5))
        show, _ = d.agent("show.get", {})
        rows, _ = d.agent("browser.list", {})
        row = [r for r in rows["data"]["pages"] if r["input"] == "4"][0] if "data" in rows else [r for r in rows["pages"] if r["input"] == "4"][0]
        run = rows["data"]["run"] if "data" in rows else rows["run"]
        order = {"input": "4", "run": run, "generation": row["generation"], "page": row["page"], "x": 300, "y": 400, "project": show["project"],
                 "log": show["log"], "revision": show["revision"], "retryKey": "page-click-1"}
        got, code = d.agent("browser.click", order)
        check("an agent without a grant cannot click", code != 0 and got.get("code") == "grant_required", got)
        got, code = d.agent("browser.click", order, "--project", show["project"], "--grant", "media")
        check("an agent's click changes the button on Program", code == 0 and until(lambda: near(d.pixel(300, 400), (0, 0, 255)), 5), got)
        code, _, err = d.page(4, "zoom", "200")
        check("zoom doubles the page", code == 0 and until(lambda: near(d.pixel(900, 900), (0, 0, 255)), 5), (err, d.pixel(900, 900)))
        d.page(4, "click", "900", "900")
        check("a click lands where the zoomed page shows it", until(lambda: near(d.pixel(900, 900), (255, 0, 0)), 5), d.pixel(900, 900))
        code, _, err = d.page(4, "home")
        check("home restores the page and its zoom", code == 0 and until(lambda: near(d.pixel(300, 400), (255, 0, 0)) and near(d.pixel(900, 900), (32, 32, 32)), 8), (err, d.pixel(300, 400), d.pixel(900, 900), d.feed(4)))
        code, _, err = d.page(4, "go", "file:///etc/passwd")
        check("a file address is refused", code != 0, err.strip()[:120])
        code, _, err = d.page(4, "go", "http://10.1.2.3/")
        check("an address outside the approval is refused", code != 0, err.strip()[:120])

        # The network boundary, from inside a page.
        check("the hostile page runs", d.live(2), d.feed(2))
        until(lambda: any(a[0] == "/result?done=1" for a in pages.asked), 60)
        time.sleep(2)
        said = dict(a[0].split("?")[1].split("=") for a in pages.seen("/result"))
        check("its own server stays reachable", said.get("own") == "OPEN", said)
        shut = ["canary", "control", "web", "file", "local", "linklocal", "lan", "socket", "image", "worker", "popup"]
        check("nothing else is", all(said.get(n) == "blocked" for n in shut) and said.get("rtc") == "undefined", said)
        check("no connection ever reached the forbidden port", canary.calls == 0 and not pages.seen("/popup"), canary.calls)
        check("the refused navigation left the page on screen", d.feed(2).get("state") == "playing" and d.feed(2).get("fault") is None, d.feed(2))

        code = d.stop()
        check("SIGTERM ends the daemon", code == 0, code)
        if code != 0:
            print(d.text()[-3000:])
        # Only this run's own: another run may use pages on the same machine.
        left = lambda: [r[4][:160] for r in processes().values() if r[4].split(" ")[0] == BIN + "/freemix-browser" or STATE in r[4]]
        check("no helper or Chromium is left", until(lambda: not left(), 5), left())
        check("no profile is left", not profiles(), profiles())
        check("the project holds nothing of its pages", not browser_files(path), browser_files(path))
        rows = decode(take)
        seen = [r[0] for r in rows if r[0] is not None]
        steps = [(b - a) % (1 << BITS) for a, b in zip(seen, seen[1:])]
        rate = (seen[-1] - seen[0]) / max(1, len(rows) - 1) * 30 if seen else 0
        repeats, missed = steps.count(0), sum(s - 1 for s in steps if s > 1)
        note("recorded", len(rows))
        note("counter_rate", "%.2f" % rate)
        note("repeats", repeats)
        note("missed", missed)
        check("every recorded frame shows a readable counter", len(rows) > 250 and len(seen) == len(rows), (len(seen), len(rows)))
        check("the counter runs at the page's own rate", abs(rate - 30) < 0.6 and all(s < 1000 for s in steps) and repeats + missed < len(rows) * 0.2, (rate, repeats, missed))
        mixed = [((b + r) / 2) for b, r in zip(base, (255, 0, 0))]
        check("half red over the camera, and the camera itself beside it", all(near(r[1], mixed) and near(r[2], base) for r in rows), (base, rows[len(rows) // 2][1:]))
    except Exception:
        print(d.text()[-2000:])
        raise
    finally:
        d.stop(signal.SIGKILL, 5)


class Watch(threading.Thread):
    """Every change of an input's state, from the start on: a fault can last less than a second."""

    def __init__(self, daemon):
        super().__init__(daemon=True)
        self.d, self.rows, self.last = daemon, [], {}
        self.start()

    def run(self):
        while self.d.p.poll() is None:
            for row in (self.d.ask("/api/media/status") or {}).get("inputs", []):
                now = (row["state"], row["fault"])
                if self.last.get(row["input"]) != now:
                    self.last[row["input"]] = now
                    self.rows.append((time.time(), row["input"]) + now)
            time.sleep(0.02)

    def after(self, number, since, test):
        return next((r for r in list(self.rows) if r[1] == number and r[0] >= since and test(r)), None)

    def recovers(self, name, number, fault, since, seconds=40):
        lost = until(lambda: self.after(number, since, lambda r: r[3] == fault), seconds)
        check("%s: the input says %s" % (name, fault), lost, [r[1:] for r in self.rows if r[1] == number])
        back = lost and until(lambda: self.after(number, lost[0], lambda r: r[2] == "playing" and r[3] is None), seconds)
        took = back[0] - lost[0] if back else -1
        check("%s: the page comes back" % name, back, "%.1f s" % took)
        return took


def case_faults():
    pages = Pages({"/form": FORM, "/loop": visits(LOOP), "/hog": visits(HOG), "/typed": "ok"})
    where = {3: pages.url("/form"), 4: pages.url("/loop"), 2: pages.url("/hog")}
    begin = time.time()
    d = Daemon(bundle("faults%d" % Daemon.count, where), where, "--browser-memory", "1600")
    watch = Watch(d)
    red = lambda: near(d.pixel(300, 400), (255, 0, 0))
    try:
        note("hang_recovery_s", "%.1f" % watch.recovers("endless loop", 4, "page_hung", begin))
        note("memory_recovery_s", "%.1f" % watch.recovers("memory hog", 2, "page_memory", begin))
        check("the pages after them show", all(until(lambda: d.live(n), 20) for n in (2, 3, 4)))
        check("the page beside them never stopped", d.feed(3).get("reconnects") == 0, d.feed(3))
        for number in (4, 2):
            d.cut(number)
            check("input %d is back on Program" % number, until(lambda: near(d.pixel(300, 400), (0, 0, 255)), 10), d.pixel(300, 400))
        d.cut(3)
        check("the page is on Program", until(red, 10))

        helper, chromium, _ = engine(3)
        since = time.time()
        os.kill(chromium, signal.SIGKILL)
        lost = until(lambda: not red(), 5, 0.01)
        check("Chromium killed on air: Program leaves the dead page", lost, d.pixel(300, 400))
        note("kill_recovery_s", "%.1f" % watch.recovers("Chromium killed", 3, "engine_ended", since))
        check("Chromium killed: the page is back on Program", until(red, 10), d.pixel(300, 400))

        since = time.time()
        for pid in engine(3)[2]:  # Chromium has a few of its own beside the page's.
            os.kill(pid, signal.SIGKILL)
        watch.recovers("renderer killed", 3, "page_load", since)
        check("renderer killed: the page is back on Program", until(red, 10), d.pixel(300, 400))

        since = time.time()
        os.kill(engine(3)[0], signal.SIGKILL)
        watch.recovers("helper killed", 3, "exited", since)
        check("helper killed: the page is back on Program", until(red, 10), d.pixel(300, 400))
        check("SIGTERM ends the daemon", d.stop() == 0)
    finally:
        d.stop(signal.SIGKILL, 5)


def case_profile():
    pages = Pages({"/kept": cookie, "/fresh": cookie})
    where = {3: pages.url("/kept"), 4: pages.url("/fresh")}
    path = bundle("profile%d" % Daemon.count, where)
    words = lambda n: "interactive,private" + (",keep" if n == 3 else "")
    copied = WORK + "/copied.freemix"
    for turn in range(2):
        d = Daemon(path, where, options=words)
        try:
            check("start %d: both pages show" % (turn + 1), d.live(3) and d.live(4), (d.feed(3), d.feed(4)))
            if turn == 1:
                check("the kept page is still signed in, the other is not", pages.seen("/kept")[-1][1] == "who=me0" and pages.seen("/fresh")[-1][1] == "", (pages.asked[-2:]))
                used = processes()[engine(3)[1]][4]
                kept = [p for p in profiles() if "=%s " % p in used]
                check("the kept profile is in the state folder, for this user only", len(kept) == 1 and os.stat(kept[0]).st_mode & 0o777 == 0o700 and browser_files(kept[0]), profiles())
                check("the project holds nothing of it", not browser_files(path), browser_files(path))
                out = WORK + "/support"
                code, said, err = d.cli("support-bundle", out, "--control", "127.0.0.1:%d" % d.control, "--project", copied)
                text = "".join(a + n + open(os.path.join(a, n), encoding="latin-1").read() for a, _, names in os.walk(out) for n in names)
                check("a support bundle says nothing of it", code == 0 and text and "me0" not in text and "Cookies" not in text and kept[0] not in text and os.path.basename(os.path.dirname(kept[0])) not in text, (code, err[-200:], len(text)))
                count = len(pages.seen("/kept"))
                code, _, err = d.page(3, "forget")
                check("forget signs the page out", code == 0 and until(lambda: len(pages.seen("/kept")) > count, 20) and pages.seen("/kept")[-1][1] == "", (err, pages.seen("/kept")[-1]))
                check("and shows it again", until(lambda: d.live(3), 20), d.feed(3))
            check("start %d: SIGTERM ends the daemon" % (turn + 1), d.stop() == 0)
        finally:
            d.stop(signal.SIGKILL, 5)
        if turn == 0:
            shutil.copytree(path, copied)
            count = len(pages.seen("/kept"))
            d = Daemon(copied, where, options=words)
            try:
                check("a copy of the project starts signed out", d.live(3) and len(pages.seen("/kept")) > count and pages.seen("/kept")[count][1] == "", pages.seen("/kept")[count:])
                d.stop()
            finally:
                d.stop(signal.SIGKILL, 5)


cases = os.environ.get("BROWSER_CASES", "").split() or ["show", "faults", "profile"]
begin = time.time()
for name in cases:
    globals()["case_" + name]()
note("seconds", "%d" % (time.time() - begin))
finish()
