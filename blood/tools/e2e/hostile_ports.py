"""Mutated traffic at every open port of a real daemon that shows and records, a minute for each door.

usage: hostile_ports.py SECONDS DOOR...      (FM_BIN, FM_WORK; HOSTILE_ASCII=1 keeps bytes over 127 away from the vMix and status ports)

The judge reads the show's frame number over one connection made before the noise. A door passes when the
frame number never stands still for long, the show keeps its rate, and the daemon keeps its memory and files.
The frame number follows the clock and jumps over frames that the show skipped. A PASS does not say that every frame
was made or that the audience saw every picture. A NOTE at the end has those numbers; nothing judges them yet.
If nobody could read the number for GAP seconds, by this program's fault or the daemon's, the door has no verdict (75).
"""
import base64, http.client, json, os, random, re, secrets, signal, socket, ssl, struct, subprocess, sys, threading, time
from program_film import film_rows, whole_film

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
SECONDS, DOORS = int((sys.argv + ["0"])[1]), sys.argv[2:]
ASCII = os.environ.get("HOSTILE_ASCII") == "1"
FPS, WRITERS, STALL, GAP = 25, 4, 1.0, 2.0
bad, unseen = [], []


def free(kind=socket.SOCK_STREAM):
    with socket.socket(socket.AF_INET, kind) as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def bend(r, data, start=0):
    """What pkgs/*/..._hostile_tests.blood does: flips, extremes, cuts, repeats, removals, noise."""
    out = bytearray(data)
    for _ in range(r.randint(0, 4)):
        if len(out) <= start:
            break
        at, how = r.randrange(start, len(out)), r.randrange(7)
        if how == 0: out[at] ^= 1 << r.randrange(8)
        elif how == 1: out[at] = r.randrange(256)
        elif how == 2:
            wide = r.choice((1, 2, 4, 8))
            out[at:at + wide] = r.choice((b"\0", b"\xff", b"\x7f")) * wide
        elif how == 3: del out[at:]
        elif how == 4: out[at:at] = out[at:at + r.randint(1, 64)] * r.choice((1, 1, 50))
        elif how == 5: del out[at:at + r.randint(1, 16)]
        else: out[at:at] = r.choice((b"\r\n", b"\n", b"\0", b"%00", b"../", "é".encode(), b": ", b"Content-Length: 5\r\n", b"Transfer-Encoding: chunked\r\n", b"99999999999999999999", b"{" * 200))
    return bytes(out)


class Show:
    def __init__(self, more=(), known=None):
        """`more` are further words for the daemon, `known` further variables."""
        self.port = {n: free() for n in ("web", "control", "vmix", "vmixhttp", "status", "lan", "omt", "rtmp")}
        self.port.update(rtc=free(socket.SOCK_DGRAM), osc=free(socket.SOCK_DGRAM))
        self.keys = {role: secrets.token_hex(32) for role in ("OPERATOR", "VIEWER", "ADMIN")}
        self.bundle, self.record = WORK + "/s.freemix", WORK + "/show.mkv"
        env = dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=WORK)
        subprocess.run([BIN + "/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL, env=env)
        os.makedirs(WORK + "/state", mode=0o700)
        self.shape()
        p = lambda n: "127.0.0.1:%d" % self.port[n]
        words = [BIN + "/freemixd", "serve", self.bundle, "--native-media", "--web-listen", p("web"), "--web-tls", "--web-host", "mixer.local", "--web-host", "127.0.0.1",
                 "--web-state-dir", WORK + "/state", "--control-listen", p("control"), "--vmix-listen", p("vmix"), "--vmix-http-listen", p("vmixhttp"), "--status-listen", p("status"),
                 "--live-lan-listen", p("lan"), "--omt-output", "1=" + p("omt"), "--osc-listen", p("osc"), "--guest-voice", "4", "--guest-rtc", p("rtc"),
                 "--record-program", self.record, "--record-on-start"]
        if "rtmp" in DOORS:
            words += ["--rtmp-publishers", WORK + "/rtmp.json"]
        words += more
        self.log = open(WORK + "/daemon.log", "wb")
        self.child = subprocess.Popen(words, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=dict(env, **(known or {}), **{"FREEMIX_%s_TOKEN" % k: v for k, v in self.keys.items()}))
        self.link, end = None, time.monotonic() + 60
        while True:
            try:
                if self.status()["recording_active"]:
                    return
            except (OSError, http.client.HTTPException, KeyError, ValueError) as error:
                self.why = repr(error)
            if self.child.poll() is not None or time.monotonic() > end:
                sys.exit("FAIL the daemon does not start (%s): %s" % (getattr(self, "why", "no recording"), self.text()[-1500:]))
            time.sleep(0.2)

    def shape(self):
        path = self.bundle + "/project.json"
        whole = json.load(open(path))
        p = whole["project"]
        rate = {"num": FPS, "den": 1}
        p["settings"]["frame_rate"] = rate
        p["settings"]["video"].update(dims={"width": 640, "height": 360}, rate=rate)
        for row in p["inputs"]:
            if row["id"]["value"] == 4: row["kind"] = "Color"
            if row["id"]["value"] == 3 and "rtmp" in DOORS:
                row["kind"] = {"NetworkStream": {"config": {"url": "rtmp://127.0.0.1:%d/live" % self.port["rtmp"], "mode": "Listener", "reconnect_attempts": 1000}}}
        json.dump(whole, open(path, "w"))
        import hashlib
        with open(os.open(WORK + "/rtmp.json", os.O_CREAT | os.O_WRONLY, 0o600), "w") as f:
            json.dump({"version": 1, "port": self.port["rtmp"], "publishers": [{"input": 3, "app": "live", "key_sha256": hashlib.sha256(b"k" * 40).hexdigest()}]}, f)

    def text(self):
        return open(WORK + "/daemon.log", errors="replace").read()

    def status(self):
        if self.link is None:
            loose = ssl.create_default_context()
            loose.check_hostname, loose.verify_mode = False, ssl.CERT_NONE
            self.link = http.client.HTTPSConnection("127.0.0.1", self.port["web"], timeout=10, context=loose)
        try:
            self.link.request("GET", "/api/status", headers={"Authorization": "Bearer " + self.keys["VIEWER"]})
            answer = self.link.getresponse()
            body = answer.read()
            if answer.status != 200:
                raise ValueError("%d %r" % (answer.status, body[:200]))
            return json.loads(body)
        except (OSError, http.client.HTTPException):
            self.link.close()
            self.link = None
            raise

    def size(self):
        d = "/proc/%d/" % self.child.pid
        rows = dict(l.split(":", 1) for l in open(d + "status"))
        return int(rows["VmRSS"].split()[0]) // 1024, len(os.listdir(d + "fd")), int(rows["Threads"])


# ------------------------------------------------------------------ what each door is told

def hello():
    c = ssl.create_default_context()
    c.check_hostname, c.verify_mode = False, ssl.CERT_NONE
    out = ssl.MemoryBIO()
    try: c.wrap_bio(ssl.MemoryBIO(), out, server_hostname="mixer.local").do_handshake()
    except ssl.SSLWantReadError: pass
    return out.read()


def web_words(show):
    host = "Host: 127.0.0.1:%d\r\n" % show.port["web"]
    token = base64.urlsafe_b64encode(show.keys["VIEWER"].encode()).decode().rstrip("=")
    form = "code=123456&name=a"
    return [("GET / HTTP/1.1\r\n%s\r\n" % host).encode(), ("GET /api/status?x=%%41 HTTP/1.1\r\n%sAuthorization: Bearer x\r\nAccept: */*\r\n\r\n" % host).encode(),
            ("GET /health HTTP/1.1\r\n%sX-Café: é\r\n\r\n" % host).encode(),
            ("POST /pair HTTP/1.1\r\n%sOrigin: https://127.0.0.1:%d\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: %d\r\n\r\n%s" % (host, show.port["web"], len(form), form)).encode(),
            ("POST /v1/guest/media/rtc HTTP/1.1\r\n%sTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n0\r\n\r\n" % host).encode(),
            ("GET /v1/control HTTP/1.1\r\n%sUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\nSec-WebSocket-Version: 13\r\n"
             "Origin: https://127.0.0.1:%d\r\nSec-WebSocket-Protocol: freemix.control.v1, freemix.bearer.%s\r\n\r\n" % (host, show.port["web"], token)).encode()]


def frame(op, body, fin=True):
    n = len(body)
    size = bytes([0x80 | n]) if n < 126 else bytes([0xfe]) + struct.pack(">H", n)
    return bytes([(0x80 if fin else 0) | op]) + size + b"\1\2\3\4" + bytes(b ^ (1 + i % 4) for i, b in enumerate(body))


def stun():
    return struct.pack(">HHI12s", 1, 20, 0x2112A442, b"abcdefghijkl") + struct.pack(">HH", 6, 9) + b"FMix:peer\0\0\0" + struct.pack(">HHI", 0x24, 4, 100)


def dtls():
    body = b"\xfe\xfd" + b"r" * 32 + b"\0\0" + b"\0\4\xc0\x2b\0\xff\1\0" + struct.pack(">H", 26) + b"\0\x0a\0\4\0\2\0\x17\0\x0d\0\4\0\2\4\3\0\x0e\0\5\0\2\0\7\0\0"
    message = b"\1" + struct.pack(">I", len(body))[1:] + b"\0\0\0\0\0" + struct.pack(">I", len(body))[1:] + body
    return b"\x16\xfe\xfd" + b"\0" * 8 + struct.pack(">H", len(message)) + message


def osc(address, tags, *parts):
    pad = lambda b: b + b"\0" * (4 - len(b) % 4)
    return pad(address) + pad(b"," + tags) + b"".join(parts)


def rtmp():
    text = lambda s: struct.pack(">H", len(s)) + s
    body = b"\2" + text(b"connect") + b"\0" + struct.pack(">d", 1) + b"\3" + text(b"app") + b"\2" + text(b"live") + text(b"tcUrl") + b"\2" + text(b"rtmp://127.0.0.1/live") + b"\0\0\x09"
    return b"\3" + b"\0" * 8 + b"c" * 1528 + b"s" * 1536 + b"\3\0\0\0" + struct.pack(">I", len(body))[1:] + b"\x14\0\0\0\0" + body


def omt(kind, body):
    return struct.pack("<BBqHi", 1, kind, 0, 0, len(body)) + body


def samples(door, show):
    """(kind, samples): how a door is reached, and valid traffic for it."""
    if door in ("web", "tlsweb"): return "tls", web_words(show)
    if door == "tls": return "tcp", [hello(), hello() + b"\x14\3\3\0\1\1" + b"\x17\3\3\0\x40" + b"x" * 64, web_words(show)[0]]
    if door == "ws": return "ws", [frame(1, b'{"Client":{"0":{"Heartbeat":{"0":{}}}}}'), frame(9, b"hi") + frame(1, b'{"Client":', False) + frame(0, b"{}}\n"), frame(8, b"\3\xe8bye"), frame(1, b"[" * 60000)]
    if door == "control":
        ask = b'{"Client":{"0":{"Handshake":{"0":{"protocol":{"major":1,"minor":0},"build":"x","client_type":"Studio","desired_role":"Viewer","resume_cursor":null}}}}}\n'
        return "tcp", [b"Bearer x\n" + ask, b"Bearer " + show.keys["VIEWER"].encode() + b"\n" + ask * 3, b"A" * 70000, b"Bearer " + show.keys["VIEWER"].encode() + b"\n" + b"[" * 65000 + b"\n"]
    if door == "vmix": return "tcp", [b"VERSION\r\nTALLY\r\nXML\r\n", b"SUBSCRIBE TALLY\r\nSUBSCRIBE ACTS\r\nUNSUBSCRIBE ACTS\r\n", b"XMLTEXT vmix/inputs/input[2]/@title\r\n", b"FUNCTION SetVolume Input=1&Value=50\r\n", b"FUNCTION SetVolumeFade Input=1&Value=50,2000\r\n", b"A" * 70000]
    if door == "vmixhttp": return "tcp", [b"GET /api/?Function=SetVolume&Input=1&Value=50 HTTP/1.1\r\nHost: 127.0.0.1\r\nAuthorization: Bearer " + show.keys["VIEWER"].encode() + b"\r\n\r\n", b"GET /api HTTP/1.1\r\nHost: a\r\nX-Caf\xc3\xa9: 1\r\n\r\n"]
    if door == "status": return "tcp", [b"GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Caf\xc3\xa9: 1\r\n\r\n", b"GET /ready HTTP/1.0\r\n\r\n"]
    if door == "lan": return "tcp", [b"GET / HTTP/1.1\r\nHost: 127.0.0.1\r\nCookie: fmlive=00\r\nRange: bytes=0-9\r\n\r\n", b"POST /join HTTP/1.1\r\nHost: 127.0.0.1\r\nOrigin: http://127.0.0.1\r\nContent-Length: 8\r\n\r\npin=1234", b"GET /live/index.m3u8 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"]
    if door == "omt": return "tcp", [omt(1, b"<OMTSubscribe Video=\"true\" />") + omt(1, b"<OMTTally Preview=\"true\" Program=\"false\" />"), omt(2, b"\0" * 32 + b"v" * 200), omt(4, b"\0" * 24 + b"a" * 400)]
    if door == "rtmp": return "tcp", [rtmp()]
    if door == "rtc": return "udp", [stun(), dtls(), b"\x80\x60\0\1" + b"\0" * 8 + b"p" * 200, b"\x80\xc8\0\6" + b"\0" * 40, b"\x40\0\0\4data"]
    if door == "osc": return "udp", [osc(b"/freemix/cut", b"s", b"token\0\0\0"), osc(b"/a/{b,c}*", b"ifsb", b"\0\0\0\1", b"\0\0\0\0", b"hi\0\0", b"\0\0\0\1x\0\0\0"), b"#bundle\0" + b"\0" * 7 + b"\1" + b"\0\0\0\x08/a\0\0,\0\0\0"]
    sys.exit("FAIL no door " + door)


def attack(show, door, seed, until, count):
    r = random.Random("%s %d" % (door, seed))
    kind, words = samples(door, show)
    port = show.port[{"tls": "web", "tlsweb": "web", "ws": "web"}.get(door, door)]
    loose = ssl.create_default_context()
    loose.check_hostname, loose.verify_mode = False, ssl.CERT_NONE
    plain = ASCII and door in ("vmix", "vmixhttp", "status")
    keep = socket.socket(socket.AF_INET, socket.SOCK_DGRAM) if kind == "udp" else None
    while time.monotonic() < until:
        data = bend(r, r.choice(words), 3073 if door == "rtmp" and r.random() < 0.9 else 0)
        if plain: data = bytes(b for b in data if b < 128)
        try:
            if keep:
                keep.sendto(data[:60000], ("127.0.0.1", port))
                count["sent"] += 1
                if count["sent"] % 64 == 0: time.sleep(0.002)
                continue
            # The web port allows each address a few connections; a crowd has many addresses.
            # Never 127.0.0.1: each connection keeps its port for a minute after its end, and the scripts beside this one take theirs there.
            where = "127.0.%d.%d" % (r.randint(1, 250), r.randint(1, 250)) if kind in ("tls", "ws") or door == "tls" else "127.0.0.2"
            s = socket.create_connection(("127.0.0.1", port), timeout=3, source_address=(where, 0))
            try:
                if kind in ("tls", "ws"): s = loose.wrap_socket(s, server_hostname="mixer.local")
                if kind == "ws":
                    s.sendall(web_words(show)[-1])
                    if b" 101 " not in s.recv(4096): count["refused"] += 1; continue
                    count["open"] += 1
                    data = b"".join(bend(r, r.choice(words)) for _ in range(8))
                at = r.randint(0, len(data))
                s.sendall(data[:at])
                if r.random() < 0.2: time.sleep(0.01)
                s.sendall(data[at:])
                count["sent"] += 1
                if r.random() < 0.5: s.shutdown(socket.SHUT_WR)
                s.settimeout(0.3)
                if s.recv(4096): count["answered"] += 1
            finally:
                s.close()
        except (OSError, ssl.SSLError):
            count["cut"] += 1


def watch(show, door):
    count = {"sent": 0, "answered": 0, "cut": 0, "refused": 0, "open": 0}
    before, first, began = show.size(), show.status()["frame"], time.monotonic()
    until = began + SECONDS
    noise = [threading.Thread(target=attack, args=(show, door, n, until, count), daemon=True) for n in range(WRITERS)]
    for t in noise: t.start()
    last, moved, longest, slow, lost, heard, blind = first, time.monotonic(), 0.0, 0.0, 0, began, 0.0
    # Until the last connection of the noise has ended too: a show can stand then as well.
    while time.monotonic() < until + 1 or any(t.is_alive() for t in noise) and time.monotonic() < until + 11:
        asked = time.monotonic()
        try: now = show.status()["frame"]
        except (OSError, http.client.HTTPException, ValueError) as error:
            if show.child.poll() is not None:
                line = [l for l in show.text().splitlines() if "trap" in l or "blame" in l][-1:]
                print("FAIL %s: the daemon ended with %d after %d messages: %s" % (door, show.child.returncode, count["sent"], line or show.text()[-300:]))
                sys.exit(1)
            lost += 1
            time.sleep(0.05)
            continue
        slow = max(slow, time.monotonic() - asked)
        blind, heard = max(blind, time.monotonic() - heard), time.monotonic()
        if now != last: last, moved = now, time.monotonic()
        longest = max(longest, time.monotonic() - moved)
        time.sleep(0.02)
    # The number and the time belong together: this program may have been held up since the last one it read.
    try: last = show.status()["frame"]
    except (OSError, http.client.HTTPException, ValueError): lost += 1
    rate = (last - first) / (time.monotonic() - began)
    blind = max(blind, time.monotonic() - heard)
    time.sleep(3)
    after, quiet = show.size(), time.monotonic()
    # The task pool starts threads for the pictures of an OMT receiver and drops them about 15 s after the last one. A leak stays.
    while (after[1] > before[1] + 8 or after[2] > before[2] + 4) and time.monotonic() < quiet + 40:
        time.sleep(1)
        after = show.size()
    back = time.monotonic() - quiet
    good = longest < STALL and rate > FPS * 0.97 and after[1] <= before[1] + 8 and after[2] <= before[2] + 4 and after[0] <= before[0] + 150 and count["sent"] > 100
    print("%s %s: %s; frame number stood %.2f s at most, %.2f frames/s; slowest answer %.2f s, %d lost, no number for %.2f s at most; MiB/files/threads %s -> %s, %.0f s after the noise"
          % ("FAIL" if not good else "PASS" if blind < GAP else "UNSEEN", door, " ".join("%s %d" % c for c in count.items() if c[1]), longest, rate, slow, lost, blind, before, after, back + 3), flush=True)
    if not good: bad.append(door)
    elif blind >= GAP: unseen.append(door)


def main():
    global show
    show = Show()
    began, first = time.monotonic(), show.status()["frame"]
    print("before: %.1f frames/s" % ((time.sleep(4), show.status()["frame"] - first)[1] / 4.0), flush=True)
    for door in DOORS: watch(show, door)
    show.child.send_signal(signal.SIGTERM)
    try: code = show.child.wait(60)
    except subprocess.TimeoutExpired: show.child.kill(); code = "none within 60 s"
    seen = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", "stream=nb_read_packets,avg_frame_rate", "-of", "csv=p=0", whole_film(show.record)], capture_output=True, text=True)
    frames = int((seen.stdout.strip().split(",") + ["0"])[1] or 0)
    want = (time.monotonic() - began) * FPS
    ok = code == 0 and not seen.stderr and frames > want * 0.95 - FPS * 5
    print("%s ends with %s; the recording holds %d of about %d frames %s" % ("PASS" if ok else "FAIL", code, frames, want, seen.stderr[:200]))
    if not ok: bad.append("the end")
    text = show.text()
    if any(k in text for k in show.keys.values()): bad.append("a token in the log")
    # "Silent" are the frames that the show skipped. For the other ones the show made the frame and the recorder got no picture.
    told = re.search(r"recorder 1: could not keep up: (\d+) pictures repeated, (\d+) of them silent", text)
    repeated, silent = (int(n) for n in told.groups()) if told else (0, 0)
    row = max(((g["end"] - g["start"], g["start"]) for part in film_rows(show.record) for g in part["gaps"] if g["kind"] != "SoundLost"), default=(0, 0))
    print("NOTE of %d frames the show skipped %d (silent in the recording), and the recording repeats a picture for %d others; at most %d in a row, at frame %d. No rule judges this" % ((frames, silent, repeated - silent) + row))
    print("log lines %d, last: %s" % (text.count("\n"), text.splitlines()[-1:]))
    if unseen and not bad: print("NO VERDICT: for %.0f s or longer nobody read the show's frame number during %s" % (GAP, ", ".join(unseen)))
    else: print("FAIL " + ", ".join(bad) if bad else "PASS hostile ports: " + " ".join(DOORS))
    sys.exit(1 if bad else 75 if unseen else 0)


if __name__ == "__main__":
    main()
