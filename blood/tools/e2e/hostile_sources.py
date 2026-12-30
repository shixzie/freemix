"""Streams that point elsewhere: playlists, keys, redirects and logins in addresses.

usage: hostile_sources.py        (FM_BIN, FM_WORK)

The stream's own server is 127.0.0.1. A second server on 127.0.0.2 stands for a service of this computer or
its network that no operator named: whatever reaches it was sent there by the stream.
"""
import base64, http.client, http.server, json, os, random, secrets, signal, socket, ssl, subprocess, sys, threading, time

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
bad, untried, asked, reached = [], [], [], []
TLS = " tls\n" in subprocess.run(["ffmpeg", "-v", "error", "-protocols"], capture_output=True, text=True).stdout.replace("\r", "")


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok else ": %s" % str(seen)[:600]), flush=True)
    if not ok: bad.append(name)


def not_tried(why, *names):
    """A row that this machine cannot try is no pass: the script ends without a verdict then."""
    for name in names: print("UNTRIED %s: %s" % (name, why), flush=True); untried.append(name)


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


def free_port():
    """Below the range from which the system gives ports, which a script beside this one may be using up."""
    while True:
        port = random.SystemRandom().randrange(20000, 32000)
        with socket.socket() as s:
            try: s.bind(("127.0.0.1", port)); return port
            except OSError: pass


def play(name, seconds, until=None, more=(), url=None, extra=None, also=None):
    """A daemon whose input 4 is the playlist of this name, or the address `url`; the state of the input at the end.
    `also` sees every whole status and may end it."""
    home, show = "%s/%s" % (WORK, name), "%s/%s.freemix" % (WORK, name)
    os.makedirs(home, exist_ok=True)
    env = {"PATH": os.environ["PATH"], "HOME": home, "FREEMIX_OPERATOR_TOKEN": keys["OPERATOR"], "FREEMIX_VIEWER_TOKEN": keys["VIEWER"]}
    if not os.path.exists(show): subprocess.run([BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL, env=env)
    path = show + "/project.json"
    whole = json.load(open(path))
    for row in whole["project"]["inputs"]:
        if row["id"]["value"] == 4: row["kind"] = {"NetworkStream": {"config": dict({"url": url or "http://127.0.0.1:%d/%s.m3u8" % (OUTER, name), "reconnect_attempts": 5}, **(extra or {}))}}
    json.dump(whole, open(path, "w"))
    port = free_port()
    log = open(home + "/log", "wb")
    child = subprocess.Popen([BIN + "/freemixd", "serve", show, "--native-media", "--port", str(port), "--allow-network-input", "4", *more], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    state, end = "?", time.monotonic() + seconds
    while time.monotonic() < end and child.poll() is None:
        try:
            c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
            c.request("GET", "/api/media/status", headers={"Authorization": "Bearer " + keys["OPERATOR"]})
            whole = json.loads(c.getresponse().read())
            rows = whole.get("inputs") or []
            c.close()
            state = ([r.get("state") for r in rows if str(r.get("id", r.get("input"))) == "4"] + [state])[0]
            if also and also(whole): break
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
# An FFmpeg without TLS does not even ask the gate for it.
check("a playlist's https address does not reach another address of this computer", len(reached) == seen and ("kept from 127.0.0.2:%d" % INNER in log or not TLS), (reached[seen:][:4], log[-500:]))
seen = len(reached)
state, log = play("allowed", 9, more=("--allow-stream-host", "127.0.0.2:%d" % INNER))
check("--allow-stream-host lets the playlist reach that server", "GET /allowed.ts" in reached[seen:], (state, reached[seen:][:4], log[-500:]))
# FFmpeg opens `httpproxy:` itself, and TLS through the gate needs that protocol. See stream_gate.blood.
before, seen = len(asked), len(reached)
state, log = play("past", 9)
check("a playlist that names httpproxy: gets a bare CONNECT line at most, never a request", len(asked) > before and not [r for r in reached[seen:] if not r.startswith("CONNECT ")], (state, asked[before:][:3], reached[seen:][:4], log[-500:]))
print("NOTE httpproxy: lines that reached the other address: %d" % len(reached[seen:]))


# ---- RTMP, SRT and plain TCP pass no gate. The daemon looks the name of their server up before each connection and judges it.
class Rtmp:
    """A server that lets FFmpeg say what it came for, and then hangs up."""
    def __init__(self, where):
        self.calls, self.targets, self.door = 0, [], socket.create_server((where, 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            link, _ = self.door.accept(); self.calls += 1
            threading.Thread(target=self.serve, args=(link,), daemon=True).start()

    def serve(self, link):
        try:
            with link, link.makefile("rb") as words:
                link.settimeout(5)
                first = words.read(1537); link.sendall(b"\3" + bytes(1536) + first[1:]); words.read(1536)
                said = b""
                while b"tcUrl" not in said or len(said.split(b"tcUrl", 1)[1]) < 200:
                    more = words.read1(4096)
                    if not more: break
                    said += more
                # The name of the field, a 2 for a text, its length in two bytes, the text.
                rest = said.split(b"tcUrl", 1)[1]
                self.targets.append(rest[3:3 + int.from_bytes(rest[1:3], "big")].decode())
        except (OSError, IndexError, ValueError): pass


class Tcp:
    """Counts who calls."""
    def __init__(self, where):
        self.calls, self.door = 0, socket.create_server((where, 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True: link, _ = self.door.accept(); self.calls += 1; link.close()


class Srt:
    """Counts what comes by UDP."""
    def __init__(self, where):
        self.calls, self.door = 0, socket.socket(socket.AF_INET, socket.SOCK_DGRAM); self.door.bind((where, 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True: self.door.recvfrom(2000); self.calls += 1


def leads(name):
    try: return {row[4][0] for row in socket.getaddrinfo(name, 1)}
    except OSError: return set()


# Debian gives its own host name 127.0.1.1. `127.1` is no address to the daemon, and every system reads it as 127.0.0.1.
near = [n for n in (socket.gethostname(), "x.localhost", "127.1") if leads(n) and all(a == "::1" or a.startswith("127.") for a in leads(n))]
if not near: sys.exit("FAIL no name leads to this computer, so these rows cannot be tried")
print("NOTE the name that leads to this computer: %s" % ("its host name" if near[0] == socket.gethostname() else near[0]))
# A direct recording of the input beside it, which plain TCP cannot have.
twin = lambda kind, name: ("--record-direct", "4=%s/%s-%s.mp4" % (WORK, kind, name)) if kind != "tcp" else ()
SRT = " srt\n" in subprocess.run(["ffmpeg", "-v", "error", "-protocols"], capture_output=True, text=True).stdout.replace("\r", "")
for kind, server, path in (("rtmp", Rtmp("0.0.0.0"), "/live/key"), ("srt", Srt("0.0.0.0"), ""), ("tcp", Tcp("0.0.0.0"), "")):
    rows = ("an address in numbers opens %s on this computer" % kind, "a name that leads to this computer opens no %s there, and the log and the status say so" % kind)
    if kind == "srt" and not SRT: not_tried("this FFmpeg has no SRT", *rows); continue
    # Without this row the silence of the next one would prove nothing.
    state, log = play(kind + "-number", 9, url="%s://127.0.0.1:%d%s" % (kind, server.port, path), more=twin(kind, "number"))
    check(rows[0], server.calls > 1, (state, server.calls, log[-500:]))
    if kind == "rtmp": check("an RTMP server hears the address that the project names", set(server.targets) == {"rtmp://127.0.0.1:%d/live" % server.port}, server.targets)
    seen = server.calls
    faults = set()
    state, log = play(kind + "-turned", 9, url="%s://%s:%d%s" % (kind, near[0], server.port, path), more=twin(kind, "turned"),
                      also=lambda whole: faults.update(r.get("fault") for r in whole.get("inputs") or [] if str(r.get("id", r.get("input"))) == "4"))
    check(rows[1], server.calls == seen and state != "playing" and "leads to this computer" in log and "NameRefused" in faults, (state, server.calls - seen, faults, log[-500:]))
    # A name of the studio's own network, where the machine has one. No row counts on it.
    lan = [n for n in (socket.gethostname(), socket.gethostname() + ".local") if any("." in a and not a.startswith(("127.", "169.254.")) for a in leads(n))]
    if kind != "rtmp" or not lan: continue
    seen = len(server.targets)
    state, log = play("rtmp-lan", 15, url="rtmp://%s:%d/live/key" % (lan[0], server.port))
    check("a server that is named hears its name and not the address", server.targets[seen:] and set(server.targets[seen:]) == {"rtmp://%s:%d/live" % (lan[0], server.port)}, (state, server.targets[seen:][:3], log[-500:]))
if not lan: print("NOTE no name leads to another address of this computer, so what a named server hears was tried by the package tests alone")


# ---- RTSP. FFmpeg follows a redirect by itself, so it may see none.
# With sound: the daemon ends a network stream that has none.
subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-f", "lavfi", "-i", "sine=r=48000", "-t", "60", "-c:v", "mpeg2video", "-g", "5", "-pix_fmt", "yuv420p", "-c:a", "mp2", "-f", "mpegts", WORK + "/film.ts"], check=True)
FILM = open(WORK + "/film.ts", "rb").read()
RATE = len(FILM) / 60


def rtp(kind, n, ticks, body, last=False): return bytes([128, kind | (128 if last else 0)]) + (n & 65535).to_bytes(2, "big") + (int(ticks) & 0xffffffff).to_bytes(4, "big") + b"\0\0\0\7" + body


# What a camera sends: the lines that describe its tracks, and each packet with its time and its track.
TRACKS = "m=video 0 RTP/AVP 33\r\na=control:BASEtrack0\r\n"
PACKETS = [(at / RATE, 0, rtp(33, n, at / RATE * 90000, FILM[at:at + 1316])) for n, at in enumerate(range(0, len(FILM), 1316))]


class Rtsp:
    """A camera. `moves` maps a path to the address of a redirect; every other path plays the film over the connection, or by UDP when it is asked to.
    `lie` is the first line and the text of an answer that names 127.0.0.2 for FFmpeg's packets.
    With `tls` it speaks TLS alone and shows a certificate that nobody vouches for."""
    def __init__(self, where, login=None, tls=None, tracks=TRACKS, packets=None):
        self.tracks, self.packets, self.links = tracks, packets or PACKETS, []
        self.tls, self.scheme, self.calls = tls, "rtsps" if tls else "rtsp", 0
        self.asked, self.moves, self.login, self.lie, self.flood, self.told = [], {}, login, None, False, []
        self.door = socket.create_server((where, 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            link, far = self.door.accept()
            threading.Thread(target=self.serve, args=(link, far[0]), daemon=True).start()

    def serve(self, link, far):
        self.calls += 1; self.links.append(link)
        try:
            if self.tls: link = self.tls.wrap_socket(link, server_side=True)
            with link, link.makefile("rb") as lines: self.talk(link, lines, far)
        except (OSError, ValueError, IndexError): pass

    def talk(self, link, lines, far):
        udp, channels = {}, {}
        while True:
            line = lines.readline()
            if not line: return
            if line[:1] == b"$": lines.read(int.from_bytes((line + lines.read(max(0, 4 - len(line))))[2:4], "big") - max(0, len(line) - 4)); continue
            verb, url, _ = line.decode().split(); head = {}
            while (row := lines.readline().strip()): k, _, v = row.decode().partition(":"); head[k.lower()] = v.strip()
            path = "/" + url.split("://", 1)[1].partition("/")[2]; self.asked.append((verb, path, head.get("authorization", "")))
            if self.flood:
                while True: link.sendall(b"A\r\n\r\n" * 4000)
            say = lambda status, *rows, body="": link.sendall(("%s\r\nCSeq: %s\r\n%s%s\r\n%s" % (status if "RTSP/" in status else "RTSP/1.0 " + status, head.get("cseq"), "".join(r + "\r\n" for r in rows), "Content-Length: %d\r\n" % len(body) if body else "", body)).encode())
            if path in self.moves: say("302 Moved", "Location: " + self.moves[path]); continue
            if self.login and self.login not in head.get("authorization", ""): say("401 Unauthorized", 'WWW-Authenticate: Digest realm="cam", nonce="0123456789"'); continue
            if verb == "OPTIONS": say("200 OK", "Public: OPTIONS, DESCRIBE, SETUP, PLAY, TEARDOWN")
            elif verb == "DESCRIBE":
                base = self.scheme + "://%s:%d%s/" % (self.door.getsockname()[0], self.port, path)
                say("200 OK", "Content-Base: " + base, "Content-Type: application/sdp", body="v=0\r\no=- 0 0 IN IP4 0.0.0.0\r\ns=x\r\nt=0 0\r\n" + self.tracks.replace("BASE", base))
            elif verb == "SETUP":
                ask, first, k = head["transport"], "200 OK", int(path[-1])
                if "interleaved=" in ask: channels[k] = int(ask.split("interleaved=")[1].split("-")[0])
                if "/TCP" not in ask:
                    udp[k] = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp[k].bind((self.door.getsockname()[0], 0)); udp[k].connect((far, int(ask.split("client_port=")[1].split("-")[0])))
                    n = udp[k].getsockname()[1]; plain = ask; ask += ";server_port=%d-%d" % (n, n + 1)
                    if self.lie:
                        if k == 0: named = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); named.bind(("127.0.0.2", n))
                        first = self.lie[0]; ask = self.lie[1].replace("ASK", plain).replace("PORT", "%d-%d" % (n, n + 1))
                say(first, "Session: 1", "Transport: " + ask)
            elif verb == "PLAY":
                say("200 OK", "Session: 1")
                if udp:
                    port = udp[0].getpeername()[1]
                    # Whoever sends to a port that takes packets from the camera alone hears that nobody is there.
                    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as other:
                        other.bind(("127.0.0.2", 0)); other.connect(("127.0.0.1", port))
                        try: [(other.send(b"stranger" * 4), time.sleep(0.1)) for _ in range(3)]; self.told.append("stranger heard")
                        except ConnectionRefusedError: self.told.append("stranger refused")
                if udp and self.lie:
                    for which, s in (("here", udp[0]), ("named", named)):
                        s.settimeout(0.3)
                        try: s.recv(2000); self.told.append(which)
                        except OSError: pass
                    udp[0].settimeout(None)
                began = time.monotonic()
                for when, k, packet in self.packets:
                    if (wait := began + when - time.monotonic()) > 0: time.sleep(wait)
                    if udp: udp[k].send(packet)
                    else: link.sendall(b"$" + bytes([channels.get(k, 2 * k)]) + len(packet).to_bytes(2, "big") + packet)
                return
            else: say("200 OK", "Session: 1")


camera, inside = Rtsp("127.0.0.1"), Rtsp("127.0.0.2")
at = lambda server, path: server.scheme + "://%s:%d%s" % (server.door.getsockname()[0], server.port, path)
state, log = play("rtsp", 25, "playing", url=at(camera, "/cam"))
check("an RTSP camera plays, over the connection it was asked on", state == "playing" and [x for x in camera.asked if x[0] == "PLAY"], (state, camera.asked[-5:], log[-500:]))
state, log = play("rtsp-udp", 25, "playing", url=at(camera, "/cam"), extra={"transport": "RtspUdp"})
check("an RTSP camera plays by UDP when the project asks for that", state == "playing", (state, camera.asked[-5:], log[-500:]))
check("FFmpeg takes packets from that camera alone", "stranger refused" in camera.told and "stranger heard" not in camera.told, camera.told)
OK = "RTSP/1.0 200 OK"
for name, lie in (("plain", (OK, "ASK;server_port=PORT;source=127.0.0.2")), ("slash", (OK, "ASK;server_port=PORT;/source=127.0.0.2,x")), ("word", (OK, "ASK;server_port=PORT;x=/tcp")),
                  ("space", (" " + OK, "ASK;server_port=PORT;source=127.0.0.2")), ("long", (OK, "ASK;server_port=PORT;/source=127.0.0.2;x=" + "a" * 4200))):
    camera.lie, camera.told, seen = lie, [], len(camera.asked)
    state, log = play("rtsp-lie-" + name, 25, "playing", url=at(camera, "/cam"), extra={"transport": "RtspUdp"})
    # A camera that was never played proves nothing.
    check("a camera cannot name another address for FFmpeg's packets (%s)" % name, state == "playing" and "here" in camera.told and "named" not in camera.told, (state, camera.told, camera.asked[seen:][-5:], log[-500:]))
camera.lie = None
camera.flood, seen = True, len(camera.asked)
state, log = play("rtsp-flood", 25, url=at(camera, "/cam"))
check("a camera that asks without end and reads nothing is cut off, and tried again", "reads nothing" in log and len(camera.asked) - seen > 1, (state, len(camera.asked) - seen, log[-500:]))
camera.flood = False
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

# ---- --record-direct opens the camera a second time, with an FFmpeg of its own that stores the camera's own packets.
# It keeps H.264 and AAC, which a real camera sends as two tracks.
def two_tracks():
    raw = lambda what, *how: subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", what, "-t", "60", *how, "pipe:1"], check=True, capture_output=True).stdout
    film = raw("testsrc=size=320x180:rate=25", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-g", "25", "-f", "h264")
    parts, sets, out, n, picture = [p.rstrip(b"\0") for p in film.split(b"\0\0\1")[1:]], {}, [], 0, 0
    for part in parts:
        kind, shows = part[0] & 31, (part[0] & 31) in (1, 5)
        if kind in (7, 8): sets[kind] = base64.b64encode(part).decode()
        cuts = [part] if len(part) <= 1300 else [bytes([part[0] & 96 | 28, kind | (128 if at == 1 else 0) | (64 if at + 1300 >= len(part) else 0)]) + part[at:at + 1300] for at in range(1, len(part), 1300)]
        for i, body in enumerate(cuts): out.append((picture / 25, 0, rtp(96, n, picture * 3600, body, shows and i + 1 == len(cuts)))); n += 1
        picture += shows
    sound, at, n = raw("sine=r=48000", "-ac", "1", "-c:a", "aac", "-f", "adts"), 0, 0
    while at < len(sound):
        size = (sound[at + 3] & 3) << 11 | sound[at + 4] << 3 | sound[at + 5] >> 5
        body = sound[at + 7:at + size]
        out.append((n * 1024 / 48000, 1, rtp(97, n, n * 1024, b"\0\x10" + (len(body) << 3).to_bytes(2, "big") + body, True))); at += size; n += 1
    out.sort(key=lambda x: x[0])
    return ("m=video 0 RTP/AVP 96\r\na=rtpmap:96 H264/90000\r\na=fmtp:96 packetization-mode=1;sprop-parameter-sets=%s,%s\r\na=control:BASEtrack0\r\n" % (sets[7], sets[8]) +
            "m=audio 0 RTP/AVP 97\r\na=rtpmap:97 mpeg4-generic/48000/1\r\na=fmtp:97 streamtype=5;profile-level-id=1;mode=AAC-hbr;sizelength=13;indexlength=3;indexdeltalength=3;config=1188\r\na=control:BASEtrack1\r\n"), out


tracks, packets = two_tracks()
twice = Rtsp("127.0.0.1", tracks=tracks, packets=packets)


def packets_of(movie):
    """The pictures and the packets of sound in a file, and how much later than the first picture the first sound is. A file or a track that is missing or empty counts 0."""
    r = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=codec_type,pts_time", "-of", "csv=p=0", movie], capture_output=True, text=True)
    rows = [row.split(",") for row in r.stdout.split()] if r.returncode == 0 else []
    times = {kind: [row[1] for row in rows if row[0] == kind] for kind in ("video", "audio")}
    first = {kind: min((float(t) for t in seen if t[:1].isdigit() or t[:1] == "-"), default=None) for kind, seen in times.items()}
    return len(times["video"]), len(times["audio"]), None if None in first.values() else first["audio"] - first["video"]


def copied(name, seconds, enough, extra=None, source=twice):
    """The input and its direct recording: the state, the recording's last report, the pictures in its first file, the log."""
    last = {}
    def seen(whole): last.update((whole.get("direct") or [{}])[0]); return enough(last)
    movie = WORK + "/" + name + ".mp4"
    state, log = play(name, seconds, url=at(source, "/cam"), extra=dict({"reconnect_attempts": 50}, **(extra or {})), more=("--record-direct", "4=" + movie), also=seen)
    return state, last, packets_of(movie)[0], log


plays = lambda: len([x for x in twice.asked if x[0] == "PLAY"])
some = lambda d: d.get("pictures", 0) >= 50
state, d, kept, log = copied("direct", 40, some)
check("a camera is recorded directly, over a connection of its own", kept >= 50 and plays() >= 2, (state, d, kept, twice.asked[-6:], log[-400:]))
twice.told, before = [], plays()
state, d, kept, log = copied("direct-udp", 40, some, {"transport": "RtspUdp"})
check("a direct recording by UDP takes packets from that camera alone", kept >= 50 and plays() - before >= 2 and len(twice.told) >= 2 and "stranger heard" not in twice.told, (state, d, kept, twice.told, log[-400:]))
twice.told, twice.lie = [], (OK, "ASK;server_port=PORT;source=127.0.0.2")
state, d, kept, log = copied("direct-lie", 40, some, {"transport": "RtspUdp"})
check("a camera cannot name another address for a direct recording's packets", kept >= 50 and twice.told.count("here") >= 2 and "named" not in twice.told, (state, d, kept, twice.told, log[-400:]))
twice.lie = None


def one_track(sound, late=0):
    """A camera that sends H.264 and this sound in one track of MPEG-TS, always at the same rate. The sound begins `late` seconds after the picture.
    The stream is kept as SOUND-LATE.ts, to compare a recording with it."""
    film = subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-itsoffset", str(late), "-f", "lavfi", "-i", "sine=r=48000", "-t", "60", "-c:v", "libx264", "-preset", "ultrafast", "-g", "25",
                           "-pix_fmt", "yuv420p", "-b:v", "1M", "-maxrate", "1M", "-bufsize", "500k", "-c:a", sound, "-muxrate", "1600k", "-f", "mpegts", "pipe:1"], check=True, capture_output=True).stdout
    with open(WORK + "/%s-%d.ts" % (sound, late), "wb") as f: f.write(film)
    return Rtsp("127.0.0.1", packets=[(i * 1316 / len(film) * 60, 0, rtp(33, i, i * 1316 / len(film) * 60 * 90000, film[i * 1316:(i + 1) * 1316])) for i in range((len(film) + 1315) // 1316)])


# The second one is silent for two seconds. In the file the sound must be as far from the picture as in the camera's own stream,
# by the times of the first packets: a copy moves neither, and 0.02 s is less than one packet of sound (0.0213) or one picture.
for name, late, pictures in (("direct-ts", 0, 50), ("silent-start", 2, 125)):
    state, d, kept, log = copied(name, 40, lambda d: d.get("pictures", 0) >= pictures, source=one_track("aac", late))
    (_, heard, behind), due = packets_of(WORK + "/" + name + ".mp4"), packets_of(WORK + "/aac-%d.ts" % late)[2]
    files = sorted(f for f in os.listdir(WORK) if f.startswith(name) and f.endswith(".mp4"))
    # A second has 47 packets of sound.
    check("a camera that sends MPEG-TS with AAC is recorded directly, in one file with its sound in step" + (", also when the sound begins later" if late else ""),
          kept >= pictures and heard >= 60 and len(files) == 1 and behind is not None and abs(behind - due) < 0.02, (state, d, kept, heard, behind, due, files, log[-400:]))
state, d, kept, log = copied("direct-mp2", 40, lambda d: d.get("state") == "failed", source=one_track("mp2"))
check("sound that MP4 does not take is named as the reason, and not tried again", d.get("state") == "failed" and d.get("reason") == "codec", (state, d, kept, log[-400:]))


def leave(d):
    """Once the recording runs the camera hangs up and sends every later caller on. True 9 s later."""
    if "since" not in moved and d.get("pictures", 0) >= 25:
        moved["since"], moved["asked"], twice.moves = time.monotonic(), len(twice.asked), {"/cam": at(inside, "/later")}
        for link in twice.links:
            try: link.shutdown(socket.SHUT_RDWR)
            except OSError: pass
    return "since" in moved and time.monotonic() - moved["since"] > 9


moved, seen = {}, len(inside.asked)
# The input gives up at its first loss, so whoever asks the camera after that is the recording.
state, d, kept, log = copied("direct-later", 50, leave, {"reconnect_attempts": 0})
check("a camera that redirects later leads its direct recording nowhere", "since" in moved and d.get("reason") in ("source_lost", "source_ended") and len(twice.asked) > moved["asked"] and len(inside.asked) == seen and "kept from 127.0.0.2:%d" % inside.port in log,
      (state, d, inside.asked[seen:][:4], log[-500:]))

# ---- RTSP in TLS. FFmpeg follows the redirect, and the gate judges where to. Some FFmpegs are built without TLS.
def checks_rtsps(server):
    """Whether this FFmpeg, told to check certificates, also checks that of an rtsps server. 7.1 does not, 8.1 does."""
    def asks(verify):
        called, heard = server.calls, len(server.asked)
        r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-tls_verify", verify, "-rtsp_transport", "tcp", "-i", at(server, "/cam"), "-t", "0.2", "-f", "null", "-"], capture_output=True, text=True, timeout=60)
        if server.calls == called: sys.exit("FAIL this FFmpeg does not even call an rtsps server: " + r.stderr[-400:])
        return len(server.asked) > heard, r.stderr[-400:]
    # Told not to check, it has to ask this camera something. Else its silence comes from a fault between the two and is no check.
    heard, why = asks("0")
    if not heard: sys.exit("FAIL this FFmpeg asks nothing of an rtsps server even when it is told not to check the certificate: " + why)
    return not asks("1")[0]


TLS_ROWS = ("an RTSP camera in TLS plays with its own certificate", "a server in TLS with a long name plays", "a redirect in TLS on the camera itself plays",
            "a redirect in TLS to rtsps of another address is refused and named", "a redirect in TLS to rtsp of another address is refused and named")


if TLS:
    # Each certificate vouches for itself and names the camera's address, in both forms of it that are used here.
    for name in ("cam", "other"):
        subprocess.run(["openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "%s/%s.key" % (WORK, name), "-out", "%s/%s.pem" % (WORK, name), "-days", "2", "-subj", "/CN=" + name,
                        "-addext", "subjectAltName=IP:127.0.0.1,IP:0:0:0:0:0:ffff:7f00:1"], check=True, capture_output=True)
    own = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); own.load_cert_chain(WORK + "/cam.pem", WORK + "/cam.key"); own.maximum_version = ssl.TLSVersion.TLSv1_2
    sealed, deep = Rtsp("127.0.0.1", tls=own), Rtsp("127.0.0.2", tls=own)
    sealed.moves = {"/deep": at(deep, "/x"), "/inner": at(inside, "/x"), "/on": at(sealed, "/cam")}
    LONG = "rtsps://[0000:0000:0000:0000:0000:ffff:7f00:0001]:%d" % sealed.port


def vouched(authority, origin=None):
    """What `play` needs for a login that names this certificate as the authority of the camera."""
    file = "%s/authority-%s-%d" % (WORK, authority, bool(origin))
    with open(file, "w") as f: json.dump({"version": 1, "address": origin or at(sealed, ""), "ca_file": "%s/%s.pem" % (WORK, authority)}, f)
    os.chmod(file, 0o600)
    return {"extra": {"credential": "cam"}, "more": ("--network-secret", "cam=" + file)}


if TLS:
    trust = {"camera": {}, "long": {}}
    checked = checks_rtsps(sealed)          # the camera hears a request in it, so what it heard is counted after it
    calls, heard = sealed.calls, len(sealed.asked)
    if checked:
        state, log = play("rtsps-stranger", 25, "failed", url=at(sealed, "/cam"))
        check("an FFmpeg that checks certificates asks nothing of an RTSP camera that vouches for itself", state == "failed" and sealed.calls > calls and len(sealed.asked) == heard, (state, sealed.calls - calls, sealed.asked[heard:][:4], log[-500:]))
        calls = sealed.calls
        state, log = play("rtsps-other", 25, "failed", url=at(sealed, "/cam"), **vouched("other"))
        check("nor of one that another authority than its login's vouches for", state == "failed" and sealed.calls > calls and len(sealed.asked) == heard, (state, sealed.calls - calls, sealed.asked[heard:][:4], log[-500:]))
        trust = {"camera": vouched("cam"), "long": vouched("cam", LONG)}
    else:
        calls = sealed.calls
        state, log = play("rtsps-unchecked", 25, "playing", url=at(sealed, "/cam"), **vouched("cam"))
        check("an authority that this FFmpeg would not look at is refused, and the camera is not called", state != "playing" and sealed.calls == calls and "needs an FFmpeg that checks rtsps certificates" in log, (state, sealed.calls - calls, log[-500:]))
    state, log = play("rtsps", 25, "playing", url=at(sealed, "/cam"), **trust["camera"])
    check("an RTSP camera in TLS plays with its own certificate", state == "playing", (state, sealed.asked[-5:], log[-500:]))
    # FFmpeg has 200 bytes for the gate's address, the login in it and this name together.
    state, log = play("rtsps-long", 25, "playing", url=LONG + "/cam", **trust["long"])
    check("a server in TLS with a long name plays", state == "playing", (state, sealed.asked[-5:], log[-500:]))
    state, log = play("rtsps-on", 25, "playing", url=at(sealed, "/on"), **trust["camera"])
    check("a redirect in TLS on the camera itself plays", state == "playing", (state, sealed.asked[-5:], log[-500:]))
    for path, server in (("/deep", deep), ("/inner", inside)):
        before, seen = len(sealed.asked), server.calls
        state, log = play("rtsps" + path[1:], 9, url=at(sealed, path), **trust["camera"])
        check("a redirect in TLS to %s of another address is refused and named" % server.scheme, len(sealed.asked) > before and server.calls == seen and "kept from 127.0.0.2:%d" % server.port in log, (state, server.calls - seen, log[-500:]))
else: not_tried("this FFmpeg has no TLS", *TLS_ROWS, "a camera in TLS whose authority is not the login's", "a playlist's https address, asked for in TLS")
if bad: sys.exit("FAIL " + ", ".join(bad))
if untried:
    print("NO VERDICT: %d rows were not tried with this FFmpeg; every other one passed" % len(untried))
    sys.exit(75)
print("PASS hostile sources")
