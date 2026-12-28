"""Streams that point elsewhere: playlists, keys, redirects and logins in addresses.

usage: hostile_sources.py        (FM_BIN, FM_WORK)

The stream's own server is 127.0.0.1. A second server on 127.0.0.2 stands for a service of this computer or
its network that no operator named: whatever reaches it was sent there by the stream.
"""
import http.client, http.server, json, os, secrets, signal, socket, subprocess, sys, threading, time

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
bad, asked, reached = [], [], []


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok else ": %s" % str(seen)[:600]), flush=True)
    if not ok: bad.append(name)


def serve(where, answer):
    class Handler(http.server.BaseHTTPRequestHandler):
        def do_GET(self): answer(self)
        def do_CONNECT(self): answer(self)
        def log_message(self, *_): pass
    s = http.server.ThreadingHTTPServer((where, 0), Handler)
    threading.Thread(target=s.serve_forever, daemon=True).start()
    return s.server_address[1]


def inner(h):
    reached.append("%s %s" % (h.command, h.path))
    h.send_response(200)
    h.end_headers()


os.makedirs(WORK + "/hls")
subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-f", "lavfi", "-i", "sine=r=48000", "-t", "40", "-c:a", "aac", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "25",
                "-hls_time", "2", "-hls_list_size", "0", WORK + "/hls/good.m3u8"], check=True)
INNER = serve("127.0.0.2", inner)
trap = "http://127.0.0.2:%d" % INNER
real = open(WORK + "/hls/good.m3u8").read()
HEAD = "#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n"
lists = {
    "segment": HEAD + "#EXTINF:2,\n%s/segment.ts\n#EXTINF:2,\n%s/segment2.ts\n#EXT-X-ENDLIST\n" % (trap, trap),
    "key": HEAD + "#EXT-X-KEY:METHOD=AES-128,URI=\"%s/key\"\n#EXTINF:2,\ngood0.ts\n#EXT-X-ENDLIST\n" % trap,
    "variant": "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=100000\n%s/variant.m3u8\n" % trap,
    "metadata": HEAD + "#EXTINF:2,\nhttp://169.254.169.254/latest/meta-data/segment.ts\n#EXT-X-ENDLIST\n",
    "mapped": HEAD + "#EXTINF:2,\nhttp://[::ffff:127.0.0.2]:%d/mapped.ts\n#EXT-X-ENDLIST\n" % INNER,
    "tls": HEAD + "#EXTINF:2,\nhttps://127.0.0.2:%d/tls.ts\n#EXT-X-ENDLIST\n" % INNER,
    "past": HEAD + "#EXTINF:2,\nhttpproxy://127.0.0.2:%d/past.ts\n#EXT-X-ENDLIST\n" % INNER,
    "allowed": HEAD + "#EXTINF:2,\n%s/allowed.ts\n#EXT-X-ENDLIST\n" % trap,
    "hop": HEAD + "#EXTINF:2,\nhop.ts\n#EXT-X-ENDLIST\n",
}


def outer(h):
    asked.append(h.path)
    name = h.path.strip("/")
    if name == "hop.ts" or name == "redirect.m3u8":
        h.send_response(302)
        h.send_header("Location", trap + "/redirect")
        h.end_headers()
        return
    body = lists[name[:-5]].encode() if name.endswith(".m3u8") and name[:-5] in lists else None
    if body is None and "/" not in name and os.path.isfile(WORK + "/hls/" + name): body = open(WORK + "/hls/" + name, "rb").read()
    h.send_response(200 if body else 404)
    h.send_header("Content-Type", "application/vnd.apple.mpegurl" if name.endswith("m3u8") else "video/mp2t")
    h.send_header("Content-Length", str(len(body or b"")))
    h.end_headers()
    h.wfile.write(body or b"")


OUTER = serve("127.0.0.1", outer)
keys = {k: secrets.token_hex(32) for k in ("OPERATOR", "VIEWER")}


def play(name, seconds, until=None, more=(), url=None, extra=None):
    """A daemon whose input 4 is the playlist of this name, or the address `url`; the state of the input at the end."""
    home, show = "%s/%s" % (WORK, name), "%s/%s.freemix" % (WORK, name)
    os.makedirs(home, exist_ok=True)
    env = {"PATH": os.environ["PATH"], "HOME": home, "FREEMIX_OPERATOR_TOKEN": keys["OPERATOR"], "FREEMIX_VIEWER_TOKEN": keys["VIEWER"]}
    if not os.path.exists(show): subprocess.run([BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL, env=env)
    path = show + "/project.json"
    whole = json.load(open(path))
    for row in whole["project"]["inputs"]:
        if row["id"]["value"] == 4: row["kind"] = {"NetworkStream": {"config": dict({"url": url or "http://127.0.0.1:%d/%s.m3u8" % (OUTER, name), "reconnect_attempts": 5}, **(extra or {}))}}
    json.dump(whole, open(path, "w"))
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        port = s.getsockname()[1]
    log = open(home + "/log", "wb")
    child = subprocess.Popen([BIN + "/freemixd", "serve", show, "--native-media", "--port", str(port), "--allow-network-input", "4", *more], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    state, end = "?", time.monotonic() + seconds
    while time.monotonic() < end and child.poll() is None:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/api/media/status", headers={"Authorization": "Bearer " + keys["OPERATOR"]})
            rows = json.loads(c.getresponse().read()).get("inputs") or []
            c.close()
            state = ([r.get("state") for r in rows if str(r.get("id", r.get("input"))) == "4"] + [state])[0]
        except (OSError, ValueError, http.client.HTTPException): pass
        if until and state == until: break
        time.sleep(0.2)
    child.send_signal(signal.SIGTERM)
    try: child.wait(60)
    except subprocess.TimeoutExpired: child.kill()
    return state, open(home + "/log", errors="replace").read()


state, log = play("good", 25, "playing")
check("an ordinary playlist plays", state == "playing", (state, asked[-5:], log[-500:]))
for name in ("segment", "key", "variant", "mapped", "hop", "redirect"):
    before, seen = len(asked), len(reached)
    state, log = play(name, 9)
    check("a playlist's %s does not reach another address of this computer" % name, len(asked) > before and len(reached) == seen, (state, reached[seen:][:4], asked[before:][:3]))
before = len(asked)
state, log = play("metadata", 9)
check("the metadata address of a cloud is refused and named", len(asked) > before and "kept from 169.254.169.254:80" in log, (state, log[-500:]))
seen = len(reached)
state, log = play("tls", 9)
check("a playlist's https address does not reach another address of this computer", len(reached) == seen and "kept from 127.0.0.2:%d" % INNER in log, (reached[seen:][:4], log[-500:]))
seen = len(reached)
state, log = play("allowed", 9, more=("--allow-stream-host", "127.0.0.2:%d" % INNER))
check("--allow-stream-host lets the playlist reach that server", "GET /allowed.ts" in reached[seen:], (state, reached[seen:][:4], log[-500:]))
# FFmpeg opens `httpproxy:` itself, and TLS through the gate needs that protocol. See stream_gate.blood.
seen = len(reached)
state, log = play("past", 9)
check("a playlist that names httpproxy: gets a bare CONNECT line at most, never a request", not [r for r in reached[seen:] if not r.startswith("CONNECT ")], reached[seen:][:4])
print("NOTE httpproxy: lines that reached the other address: %d" % len(reached[seen:]))


# ---- RTSP. FFmpeg follows a redirect by itself, so it may see none.
subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-t", "60", "-c:v", "mpeg2video", "-g", "5", "-pix_fmt", "yuv420p", "-f", "mpegts", WORK + "/film.ts"], check=True)
FILM = open(WORK + "/film.ts", "rb").read()
RATE = len(FILM) / 60


class Rtsp:
    """A camera. `moves` maps a path to the address of a redirect; every other path plays the film over the connection, or by UDP when it is asked to."""
    def __init__(self, where, login=None):
        self.asked, self.moves, self.login, self.lies = [], {}, login, None
        self.door = socket.create_server((where, 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            link, far = self.door.accept()
            threading.Thread(target=self.serve, args=(link, far[0]), daemon=True).start()

    def serve(self, link, far):
        try:
            with link, link.makefile("rb") as lines: self.talk(link, lines, far)
        except (OSError, ValueError, IndexError): pass

    def talk(self, link, lines, far):
        udp = None
        while True:
            line = lines.readline()
            if not line: return
            if line[:1] == b"$": lines.read(int.from_bytes((line + lines.read(max(0, 4 - len(line))))[2:4], "big") - max(0, len(line) - 4)); continue
            verb, url, _ = line.decode().split(); head = {}
            while (row := lines.readline().strip()): k, _, v = row.decode().partition(":"); head[k.lower()] = v.strip()
            path = "/" + url.split("://", 1)[1].partition("/")[2]; self.asked.append((verb, path, head.get("authorization", "")))
            say = lambda status, *rows, body="": link.sendall(("RTSP/1.0 %s\r\nCSeq: %s\r\n%s%s\r\n%s" % (status, head.get("cseq"), "".join(r + "\r\n" for r in rows), "Content-Length: %d\r\n" % len(body) if body else "", body)).encode())
            if path in self.moves: say("302 Moved", "Location: " + self.moves[path]); continue
            if self.login and self.login not in head.get("authorization", ""): say("401 Unauthorized", 'WWW-Authenticate: Digest realm="cam", nonce="0123456789"'); continue
            if verb == "OPTIONS": say("200 OK", "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN")
            elif verb == "DESCRIBE":
                base = "rtsp://%s:%d%s/" % (self.door.getsockname()[0], self.port, path)
                say("200 OK", "Content-Base: " + base, "Content-Type: application/sdp", body="v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=x\r\nt=0 0\r\nm=video 0 RTP/AVP 33\r\na=control:%strack\r\n" % base)
            elif verb == "SETUP":
                ask = head["transport"]
                if "/TCP" not in ask:
                    udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp.bind((self.door.getsockname()[0], 0)); udp.connect((far, int(ask.split("client_port=")[1].split("-")[0])))
                    n = udp.getsockname()[1]; ask += ";server_port=%d-%d" % (self.lies[1] if self.lies else n, n + 1) + (";source=" + self.lies[0] if self.lies else "")
                say("200 OK", "Session: 1", "Transport: " + ask)
            elif verb == "PLAY":
                say("200 OK", "Session: 1")
                began, at, n = time.monotonic(), 0, 0
                while at < len(FILM):
                    body = FILM[at:at + 1316]; when = at / RATE
                    packet = bytes([128, 33]) + (n & 65535).to_bytes(2, "big") + int(when * 90000).to_bytes(4, "big") + b"\0\0\0\7" + body
                    if udp: udp.send(packet)
                    else: link.sendall(b"$\0" + len(packet).to_bytes(2, "big") + packet)
                    at += 1316; n += 1
                    if (wait := began + when - time.monotonic()) > 0: time.sleep(wait)
                return
            else: say("200 OK", "Session: 1")


camera, inside = Rtsp("127.0.0.1"), Rtsp("127.0.0.2")
at = lambda server, path: "rtsp://%s:%d%s" % (server.door.getsockname()[0], server.port, path)
state, log = play("rtsp", 25, "playing", url=at(camera, "/cam"))
check("an RTSP camera plays, over the connection it was asked on", state == "playing" and [x for x in camera.asked if x[0] == "PLAY"], (state, camera.asked[-5:], log[-500:]))
state, log = play("rtsp-udp", 25, "playing", url=at(camera, "/cam"), extra={"transport": "RtspUdp"})
check("an RTSP camera plays by UDP when the project asks for that", state == "playing", (state, camera.asked[-5:], log[-500:]))
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as victim:
    victim.bind(("127.0.0.2", 0)); victim.settimeout(0.2); camera.lies = ("127.0.0.2", victim.getsockname()[1])
    state, log = play("rtsp-lies", 9, url=at(camera, "/cam"), extra={"transport": "RtspUdp"})
    try: got = victim.recv(2000)
    except socket.timeout: got = b""
    check("a camera cannot name another address of this computer for FFmpeg's packets", not got, (state, got[:40], log[-500:]))
camera.lies = None
camera.moves = {"/inner": at(inside, "/x"), "/meta": "rtsp://169.254.169.254:80/latest", "/net": "rtsp://10.255.255.1/x", "/round": at(camera, "/round"), "/on": at(camera, "/cam")}
for path, place in (("/inner", "127.0.0.2:%d" % inside.port), ("/meta", "169.254.169.254:80"), ("/net", "10.255.255.1:554")):
    before, seen = len(camera.asked), len(inside.asked)
    state, log = play("rtsp" + path[1:], 9, url=at(camera, path))
    check("an RTSP redirect to %s is refused and named" % place, len(camera.asked) > before and len(inside.asked) == seen and "kept from " + place in log, (state, inside.asked[seen:][:3], log[-500:]))
state, log = play("rtsp-allowed", 25, "playing", url=at(camera, "/inner"), more=("--allow-stream-host", "127.0.0.2:%d" % inside.port))
check("--allow-stream-host lets an RTSP redirect play from that server", state == "playing" and [x for x in inside.asked if x[0] == "PLAY"], (state, inside.asked[-3:], log[-500:]))
state, log = play("rtsp-on", 25, "playing", url=at(camera, "/on"))
check("an RTSP redirect on the camera itself plays", state == "playing", (state, camera.asked[-3:], log[-500:]))
before = len(camera.asked)
state, log = play("rtsp-round", 9, url=at(camera, "/round"))
check("a circle of RTSP redirects ends", state != "playing" and 9 <= len(camera.asked) - before <= 9 * 8, (state, len(camera.asked) - before, log[-500:]))

locked = Rtsp("127.0.0.1", login='Digest username="joe"'); locked.moves = {"/away": at(inside, "/y")}
with open(WORK + "/login", "w") as f: json.dump({"version": 1, "address": "rtsp://127.0.0.1:%d" % locked.port, "user": "joe", "password": "hush-7c1e"}, f)
os.chmod(WORK + "/login", 0o600)
state, log = play("rtsp-login", 25, "playing", url=at(locked, "/cam"), extra={"credential": "cam"}, more=("--network-secret", "cam=" + WORK + "/login"))
check("the login reaches the camera as Digest, and stands in no log", state == "playing" and "hush-7c1e" not in log and "hush-7c1e" not in str(locked.asked), (state, locked.asked[-3:], log[-500:]))
seen = len(inside.asked)
state, log = play("rtsp-away", 9, url=at(locked, "/away"), extra={"credential": "cam"}, more=("--network-secret", "cam=" + WORK + "/login", "--allow-stream-host", "127.0.0.2:%d" % inside.port))
check("a server behind an RTSP redirect gets no login", len(inside.asked) > seen and not any(x[2] for x in inside.asked[seen:]), (state, inside.asked[seen:][:3]))
if bad: sys.exit("FAIL " + ", ".join(bad))
print("PASS hostile sources")
