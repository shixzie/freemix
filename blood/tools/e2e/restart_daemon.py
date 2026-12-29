"""One round of restart_daemon.sh. Linux only."""
import functools, glob, hashlib, http.server, json, os, random, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.error, urllib.request

BIN, DIR, KILLS = os.environ["FM_BIN"], sys.argv[1], int(sys.argv[2])
W, H, FPS = 320, 180, 30
RUNGS = ["audio:64", "160x90:200", "320x180:500"]
OPERATOR, ADMIN = secrets.token_hex(32), secrets.token_hex(32)
FAILED = []
KEY = "k" + secrets.token_hex(20)
# Every recording by the start of its name. The first four have sound.
KINDS = ("show", "cam", "direct", "push", "fill", "key")
MTX = """
logLevel: warn
rtspAddress: 127.0.0.1:%d
rtspTransports: [tcp]
rtmpAddress: 127.0.0.1:%d
hls: no
srt: no
webrtc: no
moq: no
paths:
  all_others:
"""


def check(name, good, detail=""):
    print(("  ok   " if good else "  FAIL ") + name + (" | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def build_show():
    subprocess.run([BIN + "/freemix-cli", "new", DIR + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(DIR + "/s.freemix/project.json"))
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    row0 = p["inputs"][0]
    strip0 = next(s for s in p["input_audio_strips"] if s["input"] == row0["id"])
    for cam in (101, 102, 103):
        row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
        row.update(id={"value": cam}, name="Cam %d" % cam, kind={"NetworkStream": {"config": {
            "url": "rtsp://127.0.0.1:%d/cam%d" % (RTSP, cam), "transport": "RtspTcp", "reconnect_attempts": 100}}})
        if cam == 103:
            row["kind"]["NetworkStream"]["config"] = {"url": "rtmp://127.0.0.1:%d/live" % PUSH, "mode": "Listener", "reconnect_attempts": 1000}
        strip["input"] = {"value": cam}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    # They were running when the show was saved, so every launch starts them.
    p["stream_targets"] = [{"id": n, "name": name, "protocol": "Hls", "endpoint": "hls://%s/web/%s" % (DIR, name), "backup_endpoint": None, "key": None,
                            "output": p["outputs"][0]["id"], "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 4500,
                            "reconnect_delay_ms": 200, "reconnect_attempts": 10, "srt_latency_ms": None, "srt_passphrase": None}
                           for n, name in ((5, "ladder"), (6, "plain"))]
    p["replay"].update(sources=[{"value": 101}], retention_seconds=600)
    json.dump(whole, open(DIR + "/s.freemix/project.json", "w"))


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


class Publisher(threading.Thread):
    """An encoder in the field: it sends to the show and dials again whenever that is gone."""

    def __init__(self):
        super().__init__(daemon=True)
        self.done, self.child = False, None

    def run(self):
        while not self.done:
            self.child = subprocess.Popen(sender(880) + ["rtmp://127.0.0.1:%d/live/%s" % (PUSH, KEY)], stderr=open(DIR + "/push.log", "w"))
            self.child.wait()
            time.sleep(0.3)


def sender(hz):
    return ["ffmpeg", "-nostdin", "-v", "error", "-re", "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d" % (W, H, FPS), "-f", "lavfi", "-i", "sine=%d:r=48000" % hz,
            "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "15", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2", "-f", "flv"]


class Viewer(threading.Thread):
    """Reads one playlist as hls.js does: by its numbers, each segment once, and it leaves at the end of the stream."""

    def __init__(self, name):
        super().__init__(daemon=True)
        self.name, self.url = name, "%s%s/index.m3u8" % (BASE, name)
        self.segments, self.joins, self.bad = {}, set(), []
        self.top = -1
        self.ended = self.done = False

    def run(self):
        while not self.done:
            try:
                self.look()
            except (OSError, ValueError) as e:
                if self.segments and not self.ended:
                    self.bad.append("%s: %r" % (time.strftime("%X"), e))
            time.sleep(0.25)

    def look(self):
        text = urllib.request.urlopen(self.url, timeout=5).read().decode()
        first = int(re.search(r"#EXT-X-MEDIA-SEQUENCE:(\d+)", text).group(1))
        if first < self.top:
            self.bad.append("the list went back from %d to %d" % (self.top, first))
        self.top, n, cut, length = first, first, False, 0.0
        for line in text.splitlines():
            if line == "#EXT-X-DISCONTINUITY":
                cut = True
            elif line.startswith("#EXTINF:"):
                length = float(line[8:].split(",")[0])
            elif line and not line.startswith("#"):
                if n in self.segments:
                    if self.segments[n][0] != line:
                        self.bad.append("number %d was %s and is %s" % (n, self.segments[n][0], line))
                    # What a viewer has been given stays what it is.
                    elif hashlib.sha256(self.fetch(line) or self.segments[n][1]).digest() != self.segments[n][2]:
                        self.bad.append("%s has changed" % line)
                else:
                    if self.segments and n != max(self.segments) + 1:
                        self.bad.append("%d follows %d" % (n, max(self.segments)))
                    data = self.fetch(line)
                    if data is None:
                        self.bad.append("%s is listed and missing" % line)
                        data = b""
                    self.segments[n] = (line, data, hashlib.sha256(data).digest(), length)
                    if cut and len(self.segments) > 1:
                        self.joins.add(n)
                n, cut = n + 1, False
        self.ended = "#EXT-X-ENDLIST" in text

    def fetch(self, leaf):
        try:
            return urllib.request.urlopen(self.url.rsplit("/", 1)[0] + "/" + leaf, timeout=5).read()
        except urllib.error.HTTPError:
            return None


def status():
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % HTTP, headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def replay(*words):
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % CONTROL, "replay", *words], capture_output=True, text=True,
                       env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN), timeout=60)
    if r.returncode:
        raise SystemExit("FAILED: replay %s: %s" % (words, (r.stderr + r.stdout)[-500:]))
    return r.stdout


def digests():
    return {f: digest(DIR + "/rec/" + f) for f in os.listdir(DIR + "/rec") if f.endswith((".mp4", ".wav"))}


def recordings():
    return sorted(f for f in os.listdir(DIR + "/rec") if f.endswith(".mp4"))


def digest(path):
    with open(path, "rb") as f:
        return hashlib.file_digest(f, "sha256").hexdigest()


def launch(extra=()):
    env = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=OPERATOR)
    return subprocess.Popen(ARGS + list(extra), stdin=subprocess.DEVNULL, stdout=open(DIR + "/log", "a"), stderr=subprocess.STDOUT, env=env)


def log_tail(n=2500):
    return open(DIR + "/log").read()[-n:]


def wait(what, seconds, ready):
    end, last = time.time() + seconds, ""
    while time.time() < end:
        try:
            if ready():
                return
        except (OSError, KeyError, IndexError, ValueError) as e:
            last = repr(e)
        if daemon.poll() is not None:
            break
        time.sleep(0.1)
    try:
        now = status()
        print([(d["kind"], d["id"], d["state"], d["desired"], d["fault"]) for d in now["destinations"]], [(r["state"], r["reason"], r["take"]) for r in now["renditions"]],
              recordings(), "\n", now.get("direct"))
    except (OSError, ValueError):
        pass
    print("media server:", mtx.poll(), "senders:", [c.poll() for c in cams], open(DIR + "/mtx.log").read()[-900:])
    print([open(p).read()[-400:] for p in sorted(glob.glob(DIR + "/cam*.log"))])
    print(log_tail())
    raise SystemExit("FAILED: no %s in %d s %s" % (what, seconds, last))


for d in ("rec", "web", "exports", "home"):
    os.makedirs("%s/%s" % (DIR, d))
os.chmod(DIR + "/home", 0o700)
# Its own media server, as other scripts may run on this machine.
HTTP, CONTROL, RTSP, RTMP, PUSH = ports(5)
MTX %= (RTSP, RTMP)
build_show()
with open(os.open(DIR + "/publishers.json", os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
    json.dump({"version": 1, "port": PUSH, "publishers": [{"input": 103, "app": "live", "key_sha256": hashlib.sha256(KEY.encode()).hexdigest(), "channels": 2}]}, f)
ARGS = [BIN + "/freemixd", "serve", DIR + "/s.freemix", "--native-media", "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL,
        "--allow-network-input", "101", "--allow-network-input", "102", "--record-program", DIR + "/rec/show.mp4", "--record-on-start", "--record-wav",
        "--record-iso", "101=%s/rec/cam.mp4" % DIR, "--record-direct", "102=%s/rec/direct.mp4" % DIR,
        "--rtmp-publishers", DIR + "/publishers.json", "--rtmp-record", "103=%s/rec/push.mp4" % DIR,
        "--key-fill-input", "101", "--key-fill-fill", DIR + "/rec/fill.mp4", "--key-fill-key", DIR + "/rec/key.mp4",
        "--allow-replay", "101", "--replay-dir", DIR + "/store", "--replay-export-dir", DIR + "/exports",
        "--allow-stream", "6", "--renditions", "5=" + ",".join(RUNGS)]
web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=DIR + "/web"))
threading.Thread(target=web.serve_forever, daemon=True).start()
BASE = "http://127.0.0.1:%d/" % web.server_port

with open(DIR + "/mtx.yml", "w") as f:
    f.write(MTX)
mtx = subprocess.Popen([os.environ["FM_WORK"] + "/mediamtx/mediamtx", DIR + "/mtx.yml"], stdout=open(DIR + "/mtx.log", "w"), stderr=subprocess.STDOUT)
# A sender that finds no media server yet ends and never comes back, and on a busy machine the server takes a while.
for _ in range(300):
    with socket.socket() as knock:
        if mtx.poll() is not None or not knock.connect_ex(("127.0.0.1", RTMP)):
            break
    time.sleep(0.1)
cams = [subprocess.Popen(sender(hz) + ["rtmp://127.0.0.1:%d/cam%d" % (RTMP, cam)],
                         stderr=open("%s/cam%d.log" % (DIR, cam), "w")) for cam, hz in ((101, 440), (102, 660))]
viewers, player, daemon, field = [], None, None, Publisher()
seen, ran, stored = {}, [], []
try:
    time.sleep(1.5)
    field.start()
    for n in range(1, KILLS + 2):
        begun = time.time()
        daemon = launch()
        kept = recordings()
        wait("status", 40, lambda: status()["destinations"])
        # Repairing the files of the launch before is over by now. From here on they never change.
        for f in kept + [f[:-4] + ".wav" for f in kept if f.startswith("show")]:
            now = digest(DIR + "/rec/" + f)
            if seen.setdefault(f, now) != now:
                check("launch %d: %s is as it was" % (n, f), False)
        wait("recording and streams on air", 40, lambda: status()["renditions"][0]["state"] == "live" and
             all(d["state"] in ("recording", "live") for d in status()["destinations"] if d["desired"]) and len(recordings()) == len(kept) + len(KINDS))
        air = time.time() - begun
        if not viewers:
            wait("first segments", 20, lambda: all(os.path.exists("%s/web/%s/index.m3u8" % (DIR, x)) for x in ("plain", "ladder/0", "ladder/1", "ladder/2")))
            viewers = [Viewer(x) for x in ("plain", "ladder/0", "ladder/1", "ladder/2")]
            for v in viewers:
                v.start()
            player = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", BASE + "plain/index.m3u8", "-map", "0:v", "-map", "0:a", "-fps_mode", "passthrough",
                                       "-f", "null", "-progress", DIR + "/player", "-"], stderr=open(DIR + "/player.err", "w"))
        time.sleep(random.uniform(6, 10))
        s = status()
        said = {(d["kind"], d["id"]): d.get("continues") for d in s["destinations"]}
        ladder = s["renditions"][0]
        check("launch %d: on air after %.1f s, status says where each output goes on" % (n, air),
              said[("recorder", 1)] == (n if n > 1 else None) and (said[("stream", 6)] is None) == (n == 1) and (ladder.get("continues") is None) == (n == 1),
              "%s ladder %s" % (said, ladder.get("continues")))
        replay("capture-last", "5")
        stored.append(json.loads(replay("status", "--json"))["events"])
        # What the show has given the recorder is what the file should have.
        ran.append(next(d["accepted"] for d in status()["destinations"] if d["kind"] == "recorder") / FPS)
        if n <= KILLS:
            daemon.kill()
        else:
            daemon.send_signal(signal.SIGTERM)
        code = daemon.wait(60)
    check("the last launch ends normally", code == 0, code)
    try:
        code = player.wait(20)
    except subprocess.TimeoutExpired:
        code = "still waiting"
    time.sleep(1)
finally:
    field.done = True
    for v in viewers:
        v.done = True
    for c in [daemon, player, mtx, field.child] + cams:
        if c and c.poll() is None:
            c.kill()

files = recordings()
names = {stem: ["%s%s.mp4" % (stem, "" if n == 1 else "-%03d" % n) for n in range(1, KILLS + 2)] for stem in KINDS}
check("one file of each recording for every launch", files == sorted(sum(names.values(), [])), files)
lengths = {}
for f in files:
    # A copied camera keeps its sender's times, which are whole milliseconds. They must reach the judge unrounded.
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", DIR + "/rec/" + f, "-map", "0", "-fps_mode", "passthrough", "-enc_time_base:v", "demux", "-f", "null", "-"], capture_output=True, text=True)
    p = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=codec_type,stream_index,dts", "-of", "csv=p=0", DIR + "/rec/" + f], capture_output=True, text=True)
    last, count, back = {}, {}, 0
    for kind, at, dts in (x.split(",")[:3] for x in p.stdout.split()):
        back += at in last and int(dts) <= last[at]
        last[at], count[kind] = int(dts), count.get(kind, 0) + 1
    lengths[f] = count.get("video", 0) / FPS
    if r.returncode or r.stderr.strip() or p.stderr.strip() or back or ("audio" not in count and not f.startswith(("fill", "key"))) or lengths[f] < 2:
        check(f + " plays whole", False, "%s %d packets out of order; %s" % (count, back, (r.stderr + p.stderr)[:300]))
for f in names["show"]:
    p = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=duration", "-of", "csv=p=0", DIR + "/rec/" + f[:-4] + ".wav"], capture_output=True, text=True)
    if p.stderr.strip() or abs(float(p.stdout or 0) - lengths[f]) > 0.1:
        check(f + "'s WAV is as long as it", False, p.stdout + p.stderr[:200])
check("%d files decode without an error" % len(files), True, " ".join("%s=%.1fs" % x for x in sorted(lengths.items())))
short = {f: round(ran[n] - lengths[f], 1) for n, f in enumerate(names["show"])}
check("a kill costs a recording at most 3.5 s and a normal end nothing", all(-1 < x < 3.5 for x in short.values()) and abs(short[names["show"][-1]]) < 0.2, short)

sessions = sorted((json.load(open(p)) for p in glob.glob(DIR + "/rec/freemix-session-*.json")), key=lambda m: m["start_unix_ms"] or 0)
listed = [f["file"] for m in sessions for f in m["files"]]
check("every Program and camera file is in exactly one session", sorted(listed) == sorted(names["show"] + names["cam"]), sorted(listed))
copies = [c for m in sessions for c in m.get("copies", [])]
check("every copied and published camera file is in exactly one session, with its sheet", sorted(c["file"] for c in copies) == sorted(names["direct"] + names["push"]) and
      all(os.path.exists(DIR + "/rec/" + c["sheet"]) and c["input"] == (102 if c["file"].startswith("direct") else 103) for c in copies), sorted(c["file"] for c in copies))
off = {n: round(lengths["fill" + n[3:]] - lengths[n], 2) for n in names["key"]}
check("fill and key of every launch are equally long", all(abs(x) <= 1.1 for x in off.values()) and off[names["key"][-1]] == 0, off)
check("each session names the one before it", [m.get("continues") for m in sessions] == [None] + [m["session"] for m in sessions[:-1]], [(m["session"], m.get("continues"), m["state"]) for m in sessions])
ids = [[e.get("id") for e in x] for x in stored]
check("the replay store keeps every launch's event and adds its own", [len(x) for x in ids] == list(range(1, KILLS + 2)) and all(a == b[:len(a)] or set(map(str, a)) < set(map(str, b)) for a, b in zip(ids, ids[1:])), ids)
print("  its first event at the end: " + json.dumps(stored[-1][0])[:600])

joins = {}
for v in viewers:
    joins[v.name] = sorted(v.joins)
    check("%s: %d segments in one row, none changed, missing or repeated" % (v.name, len(v.segments)), not v.bad and v.ended, v.bad[:5])
    broken = []
    # Each part between two joins, as a player's decoder gets it.
    edges = [min(v.segments)] + joins[v.name] + [max(v.segments) + 1]
    for a, b in zip(edges, edges[1:]):
        r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "mpegts", "-i", "pipe:0", "-map", "0", "-f", "null", "-"], input=b"".join(v.segments[i][1] for i in range(a, b)), capture_output=True)
        if r.returncode or r.stderr.strip():
            broken.append((a, r.stderr[:200]))
    check("%s: all parts decode, with %d discontinuities" % (v.name, len(v.joins)), not broken and len(v.joins) == KILLS, broken)
check("the ladder's renditions are cut at the same numbers", joins["ladder/0"] == joins["ladder/1"] == joins["ladder/2"], joins)
frames = int((re.findall(r"^frame=\s*(\d+)", open(DIR + "/player").read(), re.M) or ["0"])[-1])
given = sum(s[3] for s in next(v for v in viewers if v.name == "plain").segments.values()) * FPS
check("one FFmpeg player watched it all and left at the end", code == 0 and frames >= 0.95 * given, "%s, %d of %d pictures; %s" % (code, frames, given, open(DIR + "/player.err").read()[:200]))
check("nothing but the two streams' directories was made", sorted(os.listdir(DIR + "/web")) == ["ladder", "plain"], os.listdir(DIR + "/web"))

before = digests()
check("no launch changed a file of the ones before", bool(seen) and all(before.get(f) == x for f, x in seen.items()), "%d files" % len(seen))
refused = launch(["--strict-new-paths"])
try:
    code = refused.wait(30)
except subprocess.TimeoutExpired:
    refused.kill()
    code = "runs"
check("--strict-new-paths refuses the same launch and touches nothing", code not in (0, "runs") and "already exists" in log_tail(600) and before == digests(), code)
said = re.findall(r"FREEMIXD_OUTPUT_CONTINUES\t[^\n]*", open(DIR + "/log").read())
check("the launch log says what goes on, without a path", len(said) >= KILLS * 5 and not any("/" in x for x in said), said[:5])
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:1500])
    print(log_tail(1500))
sys.exit(1 if FAILED else 0)
