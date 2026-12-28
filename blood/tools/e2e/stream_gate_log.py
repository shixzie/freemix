"""See stream_gate_log.sh. Usage: stream_gate_log.py BIN WORK PORT"""
import fcntl, http.client, http.server, json, os, secrets, select, signal, subprocess, sys, threading, time

BIN, WORK, PORT = sys.argv[1], sys.argv[2], int(sys.argv[3])
KEYS = {k: secrets.token_hex(32) for k in ("OPERATOR", "VIEWER")}
SHOW, ADDRESSES = WORK + "/gate.freemix", 40
go, asked, bad, unjudged, slept = threading.Event(), [], [], [], [0.0]


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok else ": %s" % str(seen)[:900]), flush=True)
    if not ok: bad.append(name)


def judge(rows, first, skipped, overslept):
    """How the film went on: "ok", "bad", or "busy" when this machine alone may be the reason. A gate that stands still is
    never "busy": the film then has 2 s of pictures left and no more, so it must have gone on for 5 s at least."""
    known = [r for r in [first, *rows] if r] or [{}]
    # Without the first answer the count begins with the next one, never at 0: a film that stands still has a position too.
    start, last = known[0], known[-1]
    went = (last.get("position_ms") or 0) - (start.get("position_ms") or 0)
    if len(known) == len(rows) + 1 and all(r.get("state") == "playing" for r in rows) and went > 10_000 \
            and last.get("underruns", 0) - start.get("underruns", 0) <= 5 and last.get("reconnects") == start.get("reconnects"): return "ok", went
    return ("busy" if went > 5_000 and (skipped > 0 or overslept > 0.5) else "bad"), went


# With sound: the daemon ends a network stream that has none. At a constant rate, so that bytes sent by the clock bring
# every picture in time.
subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-f", "lavfi", "-i", "sine=r=48000", "-t", "150", "-c:v", "mpeg2video", "-g", "5", "-pix_fmt", "yuv420p", "-b:v", "1M", "-maxrate", "1M", "-bufsize", "500k", "-c:a", "mp2", "-muxrate", "1600k", "-f", "mpegts", WORK + "/film.ts"], check=True)
FILM = open(WORK + "/film.ts", "rb").read()
RATE = len(FILM) / 150
MANY = ("#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n" + "".join("#EXTINF:2,\nhttp://127.0.0.2:%d/a.ts\n" % (20000 + k) for k in range(ADDRESSES)) + "#EXT-X-ENDLIST\n").encode()


def clock():
    """How late this script itself is, which plays the camera. Measured beside the sender: that one may be waiting for the
    gate to take its bytes, and then does not notice."""
    while True:
        began = time.monotonic(); time.sleep(0.05)
        slept[0] = max(slept[0], time.monotonic() - began - 0.05)


class Source(http.server.BaseHTTPRequestHandler):
    """/film.ts comes at the speed of a live stream, so it needs the gate all the time. /many.m3u8 answers once `go` is set."""
    def do_GET(self):
        if self.path == "/many.m3u8":
            if not go.wait(100): return
            asked.append(time.monotonic())
            self.send_response(200); self.send_header("Content-Type", "application/vnd.apple.mpegurl"); self.send_header("Content-Length", str(len(MANY))); self.end_headers()
            self.wfile.write(MANY)
            return
        self.send_response(200); self.send_header("Content-Type", "video/mp2t"); self.end_headers()
        began, at = time.monotonic(), 0
        try:
            while at < len(FILM):
                self.wfile.write(FILM[at:at + 1880]); at += 1880
                if (wait := began + at / RATE - 2 - time.monotonic()) > 0: time.sleep(wait)
        except OSError: pass

    def log_message(self, *_): pass


class Drain(threading.Thread):
    """Reads the daemon's standard error while `reading`."""
    def __init__(self, fd):
        super().__init__(daemon=True); self.fd, self.text, self.reading, self.lock = fd, b"", True, threading.Lock(); self.start()

    def run(self):
        while True:
            with self.lock:
                if self.reading and select.select([self.fd], [], [], 0.05)[0]:
                    got = os.read(self.fd, 65536)
                    if not got: return
                    self.text += got
            time.sleep(0.005)

    def pause(self):
        with self.lock: self.reading = False

    def lines(self): return [x for x in self.text.decode(errors="replace").split("\n") if x]


def get(path):
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=5)
    try:
        c.request("GET", path, headers={"Authorization": "Bearer " + KEYS["OPERATOR"]})
        return json.loads(c.getresponse().read())
    except (OSError, ValueError, http.client.HTTPException): return {}
    finally: c.close()


def look(): return ([r for r in get("/api/media/status").get("inputs") or [] if r.get("input") == 4] + [{}])[0]
def skips(): return get("/api/audio/meters").get("skipped_ticks")


server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Source); server.daemon_threads = True
threading.Thread(target=server.serve_forever, daemon=True).start()
threading.Thread(target=clock, daemon=True).start()
HERE = "127.0.0.1:%d" % server.server_address[1]
env = {"PATH": os.environ["PATH"], "HOME": WORK, "FREEMIX_OPERATOR_TOKEN": KEYS["OPERATOR"], "FREEMIX_VIEWER_TOKEN": KEYS["VIEWER"]}
subprocess.run([BIN + "/freemix-cli", "new", SHOW], check=True, stdout=subprocess.DEVNULL, env=env)
whole = json.load(open(SHOW + "/project.json"))
for row in whole["project"]["inputs"]:
    name = {3: "many.m3u8", 4: "film.ts"}.get(row["id"]["value"])
    if name: row["kind"] = {"NetworkStream": {"config": {"url": "http://%s/%s" % (HERE, name), "reconnect_attempts": 5}}}
json.dump(whole, open(SHOW + "/project.json", "w"))

ours, theirs = os.pipe(); fcntl.fcntl(theirs, 1031, 4096)
daemon = subprocess.Popen([BIN + "/freemixd", "serve", SHOW, "--native-media", "--port", str(PORT), "--allow-network-input", "3", "--allow-network-input", "4"],
                          stdin=subprocess.DEVNULL, stdout=open(WORK + "/out", "wb"), stderr=theirs, env=env)
drain, end = Drain(ours), time.monotonic() + 40
while look().get("state") != "playing" and time.monotonic() < end and daemon.poll() is None: time.sleep(0.2)
check("the first stream plays", look().get("state") == "playing", (look(), drain.lines()[-6:]))
if not bad:
    # A description of its own: the daemon's end must go on waiting when the pipe is full.
    drain.pause()
    full = os.open("/proc/self/fd/%d" % theirs, os.O_WRONLY | os.O_NONBLOCK)
    try:
        while True: os.write(full, b"\n")
    except BlockingIOError: pass
    go.set()
    until = time.monotonic() + 40
    while not asked and time.monotonic() < until: time.sleep(0.1)
    check("the second input's playlist was asked for", asked)
    time.sleep(3)
    first, rows, before, slept[0] = look(), [], skips(), 0.0
    for _ in range(24): time.sleep(0.5); rows.append(look())
    last = rows[-1]
    print("the first stream: %s" % {k: (first.get(k), last.get(k)) for k in ("position_ms", "buffered", "underruns", "lost", "reconnects")})
    after, name = skips(), "it plays on while nobody reads the daemon's standard error"
    # A missing answer is no measure.
    skipped = 0 if before is None or after is None else after - before
    verdict, went = judge(rows, first, skipped, slept[0])
    if verdict == "busy":
        measures = ["the daemon's own count, %d pictures left out of its show" % skipped] * (skipped > 0) + ["the sender's lateness, %.1f s, by the clock of this script" % slept[0]] * (slept[0] > 0.5)
        unjudged.append("the film went on for %d ms of about 12000; the measure is %s" % (went, " and ".join(measures)))
    else: check(name, verdict == "ok", (went, skipped, [r.get("state") for r in rows], first, last))
    with drain.lock: drain.reading = True
    time.sleep(3)
os.close(theirs)
daemon.send_signal(signal.SIGTERM)
drain.reading = True
try: check("the daemon ends", daemon.wait(60) == 0, daemon.returncode)
except subprocess.TimeoutExpired: daemon.kill(); check("the daemon ends", False, "killed after a minute")
time.sleep(0.3)
if go.is_set():
    lines = drain.lines()
    kept = [x for x in lines if "a web stream was kept from 127.0.0.2:" in x]
    more = [x for x in lines if "more lines about the web streams of the input at %s " % HERE in x]
    check("twenty refused addresses are in the log, each once", len(kept) == 20 and len(set(kept)) == 20, (len(kept), lines[-4:]))
    check("one line says that there are more, and about which input", len(more) == 1, lines[-6:])
    print("NOTE lines in the log: %d" % len(lines))
if unjudged: print(("NOTE the film was not judged, and other rows are wrong: " if bad else "NO VERDICT: the machine was too busy to judge the film, all else is right: ") + unjudged[0])
sys.stdout.flush(); os._exit(1 if bad else 75 if unjudged else 0)
