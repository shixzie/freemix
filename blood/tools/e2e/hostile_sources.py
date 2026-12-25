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


def play(name, seconds, until=None, more=()):
    """A daemon whose input 4 is this address; the state of the input at the end."""
    home, show = "%s/%s" % (WORK, name), "%s/%s.freemix" % (WORK, name)
    os.makedirs(home, exist_ok=True)
    env = {"PATH": os.environ["PATH"], "HOME": home, "FREEMIX_OPERATOR_TOKEN": keys["OPERATOR"], "FREEMIX_VIEWER_TOKEN": keys["VIEWER"]}
    if not os.path.exists(show): subprocess.run([BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL, env=env)
    path = show + "/project.json"
    whole = json.load(open(path))
    for row in whole["project"]["inputs"]:
        if row["id"]["value"] == 4: row["kind"] = {"NetworkStream": {"config": {"url": "http://127.0.0.1:%d/%s.m3u8" % (OUTER, name), "reconnect_attempts": 5}}}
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
if bad: sys.exit("FAIL " + ", ".join(bad))
print("PASS hostile sources")
