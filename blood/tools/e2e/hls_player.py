"""One round of hls_player.sh: DIR HLS.JS KILLS. Linux only."""
import functools, http.server, json, os, random, re, secrets, shutil, signal, socket, subprocess, sys, threading, time, urllib.error, urllib.request

DIR, SCRIPT, KILLS = sys.argv[1], sys.argv[2], int(sys.argv[3])
import hls_rules
import web_cdp

BIN = os.environ["FM_BIN"]
OPERATOR, ADMIN = secrets.token_hex(32), secrets.token_hex(32)
FAILED = []
STREAMS = {"ladder": ["ladder/0", "ladder/1", "ladder/2"], "plain": ["plain"]}
PAGE = """<!doctype html><title>player</title><video id=ladder muted playsinline></video><video id=plain muted playsinline></video><script src=/hls.min.js></script><script>
const seen={};
for(const name of ['ladder','plain']){
  const v=document.getElementById(name),h=new Hls({debug:false}),s=seen[name]={errors:[],samples:[],cuts:0,ended:false,levels:0};
  h.on(Hls.Events.ERROR,(e,d)=>s.errors.push({at:Date.now(),fatal:d.fatal,type:d.type,details:d.details,why:String(d.error&&d.error.message||d.reason||'')}));
  h.on(Hls.Events.MANIFEST_PARSED,(e,d)=>{s.levels=d.levels.length;v.play().catch(e=>s.errors.push({fatal:true,details:'play: '+e}))});
  h.on(Hls.Events.FRAG_CHANGED,(e,d)=>{if(s.cc!==undefined&&d.frag.cc!==s.cc)s.cuts++;s.cc=d.frag.cc});
  v.addEventListener('ended',()=>s.ended=true);
  h.loadSource('/'+name+'/index.m3u8');h.attachMedia(v);
  setInterval(()=>{const q=v.getVideoPlaybackQuality();s.samples.push([Date.now(),v.currentTime,h.playingDate?h.playingDate.getTime():0,q.totalVideoFrames,q.droppedVideoFrames])},100);
}
</script>"""


def check(name, good, detail=""):
    print(("  ok   " if good else "  FAIL ") + name + (" | " + str(detail)[:900] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def build_show():
    subprocess.run([BIN + "/freemix-cli", "new", DIR + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(DIR + "/s.freemix/project.json"))
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": 30, "den": 1}
    p["settings"]["video"].update(dims={"width": 320, "height": 180}, rate={"num": 30, "den": 1})
    p["stream_targets"] = [{"id": n, "name": name, "protocol": "Hls", "endpoint": "hls://%s/web/%s" % (DIR, name), "backup_endpoint": None, "key": None,
                            "output": p["outputs"][0]["id"], "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 4500,
                            "reconnect_delay_ms": 200, "reconnect_attempts": 10, "srt_latency_ms": None, "srt_passphrase": None}
                           for n, name in ((5, "ladder"), (6, "plain"))]
    json.dump(whole, open(DIR + "/s.freemix/project.json", "w"))


class Quiet(http.server.SimpleHTTPRequestHandler):
    extensions_map = {".m3u8": "application/vnd.apple.mpegurl", ".ts": "video/mp2t", ".js": "text/javascript", ".html": "text/html", "": "application/octet-stream"}

    def log_message(self, *_):
        pass

    def end_headers(self):
        self.send_header("Cache-Control", "no-store")
        super().end_headers()


class Watcher(threading.Thread):
    """Reads one playlist four times a second, holds it to the rules and keeps every segment."""

    def __init__(self, name):
        super().__init__(daemon=True)
        self.name, self.rules, self.data, self.gone, self.done = name, hls_rules.Rules(name), {}, [], False
        self.lost = []

    def run(self):
        while not self.done:
            try:
                rows = self.rules.look(urllib.request.urlopen("%s%s/index.m3u8" % (BASE, self.name), timeout=5).read().decode())
                for r in rows:
                    if r[0] not in self.data:
                        self.data[r[0]] = urllib.request.urlopen("%s%s/%s" % (BASE, self.name, r[1]), timeout=5).read()
                # The last one to leave must stay for as long as the list that held it.
                left = rows[0][0] - 1
                if left in self.data and left not in self.gone:
                    self.gone.append(left)
                    if not os.path.exists("%s/web/%s/%s" % (DIR, self.name, self.rules.seen[left][1])):
                        self.lost.append(left)
            except (OSError, ValueError) as e:
                if self.data:
                    self.rules.say("cannot be read: %r" % e)
            time.sleep(0.25)


def ends(data):
    """First and last time of picture and sound in a segment, in seconds."""
    r = subprocess.run(["ffprobe", "-v", "error", "-f", "mpegts", "-show_entries", "packet=codec_type,pts_time,duration_time", "-of", "csv=p=0", "pipe:0"], input=data, capture_output=True)
    out = {}
    for line in r.stdout.decode().split():
        kind, pts, long = line.split(",")[:3]
        if pts == "N/A":
            continue
        a, b = float(pts), float(pts) + (float(long) if long not in ("N/A", "") else 0)
        lo, hi = out.get(kind, (a, b))
        out[kind] = (min(lo, a), max(hi, b))
    return out


def status():
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % HTTP, headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def until(what, seconds, ready):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if ready():
                return
        except (OSError, KeyError, IndexError, ValueError):
            pass
        time.sleep(0.1)
    print(open(DIR + "/log").read()[-2000:])
    raise SystemExit("FAILED: no %s in %d s" % (what, seconds))


held = [socket.create_server(("127.0.0.1", 0)) for _ in range(2)]
HTTP, CONTROL = (s.getsockname()[1] for s in held)
for s in held:
    s.close()
os.makedirs(DIR + "/home", mode=0o700)
os.makedirs(DIR + "/web")
build_show()
open(DIR + "/web/player.html", "w").write(PAGE)
shutil.copy(SCRIPT, DIR + "/web/hls.min.js")
web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=DIR + "/web"))
threading.Thread(target=web.serve_forever, daemon=True).start()
BASE = "http://127.0.0.1:%d/" % web.server_port
ENV = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=OPERATOR)
ARGS = [BIN + "/freemixd", "serve", DIR + "/s.freemix", "--native-media", "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL,
        "--allow-stream", "6", "--renditions", "5=audio:64,160x90:200,320x180:500"]
daemon = browser = None
watchers, kills, backs = [], [], []
try:
    for n in range(KILLS + 1):
        daemon = subprocess.Popen(ARGS, stdin=subprocess.DEVNULL, stdout=open(DIR + "/log", "a"), stderr=subprocess.STDOUT, env=ENV)
        until("streams on air", 40, lambda: status()["renditions"][0]["state"] == "live" and all(d["state"] == "live" for d in status()["destinations"] if d["desired"]))
        backs.append(time.time())
        if n == 0:
            until("first segments", 20, lambda: all(os.path.exists("%s/web/%s/index.m3u8" % (DIR, x)) for v in STREAMS.values() for x in v))
            watchers = [Watcher(x) for v in STREAMS.values() for x in v]
            for w in watchers:
                w.start()
            browser = web_cdp.Browser()
            print("  " + browser.version)
            page = browser.page(browser.context(), 800, 600, phone=False)
            page.open(BASE + "player.html")
        time.sleep(random.uniform(14, 18))
        if n < KILLS:
            daemon.kill()
            kills.append(time.time())
        else:
            daemon.send_signal(signal.SIGTERM)
        code = daemon.wait(60)
    check("the last launch ends normally", code == 0, code)
    end = time.time() + 40
    while time.time() < end and not page.run("seen.ladder.ended&&seen.plain.ended"):
        time.sleep(0.5)
    seen = page.run("seen")
    text = open(DIR + "/web/ladder/index.m3u8").read()
    time.sleep(1)
finally:
    for w in watchers:
        w.done = True
    if browser:
        browser.close()
    if daemon and daemon.poll() is None:
        daemon.kill()

for name, s in seen.items():
    fatal = [e for e in s["errors"] if e["fatal"]]
    kinds = {}
    for e in s["errors"]:
        kinds[e["details"]] = kinds.get(e["details"], 0) + 1
    check("%s: hls.js reports no fatal error" % name, not fatal, fatal or "others: %s" % kinds)
    # From the first picture to the end: how long did it stand still?
    rows = [r for r in s["samples"] if r[1] > 0]
    stalls, since = [], None
    for a, b in zip(rows, rows[1:]):
        if b[1] - a[1] < 0.02:
            since = since or a[0]
        elif since:
            if a[0] - since >= 200:
                stalls.append((since / 1000, (a[0] - since) / 1000))
            since = None
    per = [round(sum(t for at, t in stalls if k <= at < (kills + [9e12])[i + 1]), 1) for i, k in enumerate(kills)]
    before = round(sum(t for at, t in stalls if at < kills[0]), 1)
    lag = sorted((r[0] - r[2]) / 1000 for r in rows if r[2] and r[0] / 1000 < kills[0])
    check("%s: it plays to the end over %d breaks" % (name, KILLS), s["ended"] and s["cuts"] == KILLS and rows[-1][3] > 0, "ended %s, %d breaks, %d pictures, %d dropped" % (s["ended"], s["cuts"], rows[-1][3], rows[-1][4]))
    check("%s: it stands still for at most 12 s after a kill and never otherwise" % name, before == 0 and max(per) <= 12, "stalled for %s s after the kills, %s s before; %.1f s behind the show" % (per, before, lag[len(lag) // 2] if lag else -1))

peaks, joins = {}, []
for w in watchers:
    check("%s: %d segments, every version keeps the rules" % (w.name, len(w.data)), not w.rules.bad and w.rules.over and len(w.data) >= 8 * (KILLS + 1), w.rules.bad[:6])
    check("%s: a segment that leaves the list stays on the disk" % w.name, not w.lost and w.gone, w.lost)
    seen = w.rules.seen
    peaks[w.name.split("/")[-1] + "/index.m3u8"] = max(len(w.data[n]) * 8 / seen[n][2] for n in w.data)
    off, over = [], []
    for n in sorted(w.data):
        now = ends(w.data[n])
        main = now.get("video") or now["audio"]
        cut = n + 1 in seen and seen[n + 1][5]
        if n + 1 in w.data and not cut:
            after = ends(w.data[n + 1])
            off.append(abs(((after.get("video") or after["audio"])[0] - main[0]) - seen[n][2]))
        if n + 1 not in w.data or cut:
            # The player begins the next part when the list says this one is over. Sound that lasts longer overlaps it.
            over.append(round(1000 * (now["audio"][1] - main[0] - seen[n][2])) if "audio" in now else 0)
    check("%s: each length in the list is the segment's own" % w.name, max(off) < 0.03, "%.1f ms off at most" % (1000 * max(off)))
    if "audio" in ends(w.data[max(w.data)]):
        joins.append((w.name, over))
check("sound laps over a break by less than two of its packets", all(max(o) <= 43 for _, o in joins), "ms by stream and break, less than none is a gap: %s" % joins)
wrong = hls_rules.master(text, peaks)
check("the master playlist says what is true", not wrong, wrong)
at = {w.name: {n for n, r in w.rules.seen.items() if r[5]} for w in watchers}
check("renditions break at the same numbers and carry the same dates", at["ladder/0"] == at["ladder/1"] == at["ladder/2"] and len(at["plain"]) == KILLS and
      all(abs(a.rules.seen[n][4] - b.rules.seen[n][4]) <= 50 for a in watchers[:3] for b in watchers[:3] for n in a.rules.seen if n in b.rules.seen and a.rules.seen[n][4] and b.rules.seen[n][4]), at)
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:1500])
    print(open(DIR + "/log").read()[-1500:])
sys.exit(1 if FAILED else 0)
