"""See hls_low_latency.sh: DIR HLS.JS MOST_MS. Linux only."""
import http.client, http.server, json, os, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.request

import clock_camera
import web_cdp

DIR, SCRIPT, MOST, BIN = sys.argv[1], sys.argv[2], int(sys.argv[3]), os.environ["FM_BIN"]
W, H, FPS = clock_camera.W, clock_camera.H, clock_camera.FPS
OPERATOR, ADMIN, VIEWER = secrets.token_hex(32), secrets.token_hex(32), secrets.token_hex(32)
FAILED, STREAMS = [], {"plain": 6, "low": 7}
PAGE = """<!doctype html><title>player</title><video id=plain muted playsinline></video><video id=low muted playsinline></video><script src=/hls.min.js></script><script>
const seen={},W=%d,H=%d,START=%d,line=document.createElement('canvas');line.width=W;line.height=1;
const pen=line.getContext('2d',{willReadFrequently:true});
for(const [name,id] of [['plain',6],['low',7]]){
  const v=document.getElementById(name),again={maxTimeToFirstByteMs:20000,maxLoadTimeMs:20000,timeoutRetry:{maxNumRetry:9,retryDelayMs:0,maxRetryDelayMs:0},errorRetry:{maxNumRetry:60,retryDelayMs:500,maxRetryDelayMs:1000}},
    h=new Hls({lowLatencyMode:true,maxLiveSyncPlaybackRate:1.2,manifestLoadPolicy:{default:again},playlistLoadPolicy:{default:again},fragLoadPolicy:{default:again}}),s=seen[name]={errors:[],late:[],cuts:0,ended:false,parts:0};
  h.on(Hls.Events.ERROR,(e,d)=>s.errors.push({fatal:d.fatal,details:d.details,why:String(d.error&&d.error.message||d.reason||'')}));
  h.on(Hls.Events.MANIFEST_PARSED,()=>v.play().catch(e=>s.errors.push({fatal:true,details:'play: '+e})));
  h.on(Hls.Events.FRAG_LOADED,(e,d)=>{if(d.part)s.parts++});
  h.on(Hls.Events.FRAG_CHANGED,(e,d)=>{if(s.cc!==undefined&&d.frag.cc!==s.cc)s.cuts++;s.cc=d.frag.cc});
  v.addEventListener('ended',()=>s.ended=true);
  h.loadSource('/v1/hls/'+id+'/index.m3u8');h.attachMedia(v);
  setInterval(()=>{if(!v.videoWidth)return;pen.drawImage(v,0,H/2,W,1,0,0,W,1);const p=pen.getImageData(0,0,W,1).data;let t=0;
    for(let i=0;i<32;i++)if(p[Math.floor((i+.5)*W/32)*4]>128)t+=2**i;
    const at=Date.now()-START;if(t>0&&t<=at)s.late.push([at,at-t,Math.round((h.latency||0)*1000),v.currentTime,v.getVideoPlaybackQuality().droppedVideoFrames])},100);
}
</script>""" % (W, H, int(clock_camera.START * 1000))


def check(name, good, detail=""):
    print(("  ok   " if good else "  FAIL ") + name + (" | " + str(detail)[:900] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def port(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


HTTP, CONTROL, HLS, SRT = port(), port(), port(), port(socket.SOCK_DGRAM)
WAITS = []


class Front(http.server.BaseHTTPRequestHandler):
    """The web server that a public page needs before the show's own listener, which is local and wants a token."""
    protocol_version = "HTTP/1.1"

    def log_message(self, *_):
        pass

    def do_GET(self):
        kind, code = "text/html", 200
        if self.path == "/":
            body = PAGE.encode()
        elif self.path == "/hls.min.js":
            body, kind = open(SCRIPT, "rb").read(), "text/javascript"
        else:
            begun = time.time()
            try:
                # One connection for each thread, kept as the browser keeps its own.
                c = getattr(self, "show", None)
                if c is None:
                    c = self.show = http.client.HTTPConnection("127.0.0.1", HLS, timeout=20)
                c.request("GET", self.path, headers={"Authorization": "Bearer " + VIEWER, "Connection": "keep-alive"})
                r = c.getresponse()
                body, code, kind = r.read(), r.status, r.getheader("Content-Type") or "text/plain"
                if r.getheader("Connection") == "close":
                    c.close()
            except (OSError, http.client.HTTPException):
                self.show, body, code, kind = None, b"", 502, "text/plain"
            if "_HLS_msn" in self.path or "/part-" in self.path:
                WAITS.append(("_HLS_msn" in self.path, time.time() - begun, code))
        self.send_response(code)
        self.send_header("Content-Type", kind)
        self.send_header("Content-Length", str(len(body)))
        self.send_header("Cache-Control", "no-store")
        self.end_headers()
        self.wfile.write(body)


def build_show():
    subprocess.run([BIN + "/freemix-cli", "new", DIR + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(DIR + "/s.freemix/project.json"))
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    p["inputs"][0]["kind"] = {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % SRT, "mode": "Listener", "reconnect_attempts": 1000, "reconnect_delay_ms": 200, "jitter_ms": 120}}}
    p["stream_targets"] = [{"id": n, "name": name, "protocol": "Hls", "endpoint": "hls://%s/web/%s" % (DIR, name), "backup_endpoint": None, "key": None,
                            "output": p["outputs"][0]["id"], "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 4500,
                            "reconnect_delay_ms": 200, "reconnect_attempts": 10, "srt_latency_ms": None, "srt_passphrase": None} for name, n in STREAMS.items()]
    json.dump(whole, open(DIR + "/s.freemix/project.json", "w"))
    return p["inputs"][0]["id"]["value"]


def get(path):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (HTTP, path), headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(q, timeout=5) as r:
        return r.read()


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


def middle(x):
    return sorted(x)[len(x) // 2] if x else None


class Camera(threading.Thread):
    """Dials again whenever the show is gone."""

    def __init__(self):
        super().__init__(daemon=True)
        self.done, self.child = False, None

    def run(self):
        while not self.done:
            self.child = clock_camera.sender("srt://127.0.0.1:%d?mode=caller&latency=120000" % SRT, DIR + "/camera.log")
            self.child.wait()
            time.sleep(0.2)


def on_program():
    """How late the camera is on Program."""
    out = []
    for _ in range(20):
        at = clock_camera.now()
        raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", "scale=%d:%d:flags=neighbor" % (W, H), "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"], input=get("/api/monitor/program"), capture_output=True).stdout
        if len(raw) == W * H:
            out.append(at - clock_camera.read(raw[W * (H // 2):], 1))
        time.sleep(0.2)
    return middle(out)


os.makedirs(DIR + "/home", mode=0o700)
os.makedirs(DIR + "/web")
IDENT = build_show()
front = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Front)
threading.Thread(target=front.serve_forever, daemon=True).start()
ENV = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIXD_HLS_TOKEN=VIEWER)
ARGS = [BIN + "/freemixd", "serve", DIR + "/s.freemix", "--native-media", "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL, "--hls-listen", "127.0.0.1:%d" % HLS,
        "--srt-input", "%d=listener:127.0.0.1:%d" % (IDENT, SRT), "--allow-stream", "6", "--allow-stream", "7", "--low-latency-hls", "7"]


def launch():
    d = subprocess.Popen(ARGS, stdin=subprocess.DEVNULL, stdout=open(DIR + "/log", "a"), stderr=subprocess.STDOUT, env=ENV)
    until("streams on air", 40, lambda: all(x["state"] == "live" for x in json.loads(get("/api/media/status"))["destinations"] if x["desired"]))
    until("camera", 20, lambda: json.loads(get("/api/media/status"))["srt"]["inputs"][0]["pictures"] > 5)
    return d


daemon = browser = None
camera = Camera()
try:
    camera.start()
    daemon = launch()
    until("playlists", 20, lambda: all(os.path.exists("%s/web/%s/index.m3u8" % (DIR, x)) for x in STREAMS))
    time.sleep(8)
    browser = web_cdp.Browser()
    print("  " + browser.version)
    page = browser.page(browser.context(), 800, 600, phone=False)
    page.open("http://127.0.0.1:%d/" % front.server_port)
    time.sleep(20)
    program = on_program()
    first = page.run("seen")
    text = open(DIR + "/web/low/index.m3u8").read()
    held = [w for w in WAITS]
    daemon.kill()
    killed = time.time()
    daemon.wait()
    daemon = launch()
    time.sleep(20)
    for n in STREAMS.values():
        q = urllib.request.Request("http://127.0.0.1:%d/api/stream/stop" % HTTP, data=json.dumps({"target": n}).encode(), headers={"Authorization": "Bearer " + OPERATOR, "Content-Type": "application/json"})
        urllib.request.urlopen(q, timeout=10).read()
    end = time.time() + 40
    while time.time() < end and not page.run("seen.low.ended&&seen.plain.ended"):
        time.sleep(0.5)
    last = page.run("seen")
    daemon.send_signal(signal.SIGTERM)
    code = daemon.wait(60)
    check("the last launch ends normally", code == 0, code)
finally:
    camera.done = True
    if browser:
        browser.close()
    for c in (daemon, camera.child):
        if c and c.poll() is None:
            c.kill()

glass = {}
for name in STREAMS:
    rows = [r for r in first[name]["late"] if r[0] > first[name]["late"][-1][0] - 8000]
    glass[name] = middle([r[1] for r in rows])
    spread = sorted(r[1] for r in rows)
    print("  %s: camera to page %s ms (%s to %s), Program to page %s ms, hls.js itself says %s ms; %s pictures dropped" % (
        name, glass[name], spread[0], spread[-1], glass[name] - program, middle([r[2] for r in rows]), rows[-1][4]))
print("  camera to Program %d ms" % program)
check("the low-latency page is at most %d ms behind Program" % MOST, glass["low"] - program <= MOST, "%d ms, ordinary %d ms" % (glass["low"] - program, glass["plain"] - program))
check("it gains more than a segment", glass["plain"] - glass["low"] > 2000, "%d ms" % (glass["plain"] - glass["low"]))
check("hls.js loads parts of the one stream only", first["low"]["parts"] > 50 and first["plain"]["parts"] == 0, (first["low"]["parts"], first["plain"]["parts"]))
waits = sorted(w[1] for w in held if w[0])
check("playlist requests wait for the part they name and are answered", len(waits) > 50 and all(w[2] == 200 for w in held) and waits[-1] < 1 and waits[len(waits) // 2] > 0.02,
      "%d of %d requests waited %d ms in the middle and %d at most" % (len(waits), len(held), waits[len(waits) // 2] * 1000, waits[-1] * 1000))
parts = [float(x) for x in re.findall(r"#EXT-X-PART:DURATION=([0-9.]+)", text)]
most = float(re.search(r"PART-TARGET=([0-9.]+)", text).group(1))
check("parts have the length that the list says", parts and max(parts) <= most <= 0.21, "%d parts, %.3f to %.3f s, target %.3f" % (len(parts), min(parts), max(parts), most))
for name in STREAMS:
    s = last[name]
    fatal = [e for e in s["errors"] if e["fatal"]]
    kinds = {}
    for e in s["errors"]:
        kinds[e["details"]] = kinds.get(e["details"], 0) + 1
    check("%s: plays through the killed show until its stream is stopped" % name, not fatal and s["ended"] and s["cuts"] == 1, fatal or "ended %s, %d break, others: %s" % (s["ended"], s["cuts"], kinds))
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:1500])
    print(open(DIR + "/log").read()[-1500:])
    print(text[-1500:])
sys.exit(1 if FAILED else 0)
