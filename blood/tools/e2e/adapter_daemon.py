"""See adapter_daemon.sh. Usage: adapter_daemon.py BIN WORK PORT"""
import array, json, math, os, secrets, shutil, signal, struct, subprocess, sys, threading, time, urllib.error, urllib.request, zlib

BIN, WORK, PORT = sys.argv[1], sys.argv[2], int(sys.argv[3])
W, H, FPS = 320, 180, 30
RED, BLUE, GREEN, BLACK = (200, 30, 40), (30, 40, 200), (16, 160, 48), (0, 0, 0)
BUNDLE, CARDS, LOG = WORK + "/show.freemix", WORK + "/cards", WORK + "/daemon.log"
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
child = None


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    if os.path.exists(LOG): print("".join(open(LOG, errors="replace").readlines()[-25:]), file=sys.stderr)
    if child and child.poll() is None: child.kill()
    subprocess.run(["pkill", "-KILL", "-f", WORK + "/"], check=False)
    os._exit(1)


def ok(text): print("PASS " + text, flush=True)


def need(what, text):
    if not what: fail(text)


def wait(text, seconds, probe, step=0.1):
    end = time.monotonic() + seconds
    while True:
        got = probe()
        if got: return got
        if time.monotonic() > end: fail("%s: not within %d s; Program %r; ports:\n%s" % (text, seconds, program(), "\n".join(json.dumps(d) for d in ports().values())))
        time.sleep(step)


def http(method, path, body=None, token=OPERATOR):
    r = urllib.request.Request("http://127.0.0.1:%d%s" % (PORT, path), method=method, data=json.dumps(body).encode() if body is not None else None,
                               headers={"Authorization": "Bearer " + token, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(r, timeout=10) as a: return a.status, a.read()
    except urllib.error.HTTPError as e: return e.code, e.read()
    except OSError as e: return 0, str(e).encode()


def ports():
    code, body = http("GET", "/api/media/status")
    return {(d["device"]["kind"], d["device"]["id"]): d for d in json.loads(body)["device_ports"]} if code == 200 else {}


def port(kind, number):
    for (k, n), d in ports().items():
        if n == number and k.endswith(kind): return d["device"]
    return {"state": "absent", "retries": -1, "fault": None, "signal": None}


def decode(args, data=None):
    return subprocess.run(["/usr/bin/ffmpeg", "-nostdin", "-v", "error"] + args, input=data, capture_output=True).stdout


def program(at=(W // 2, H // 2)):
    code, body = http("GET", "/api/monitor/program")
    if code != 200: return None
    raw = decode(["-f", "png_pipe", "-i", "-", "-s", "%dx%d" % (W, H), "-sws_flags", "neighbor", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], body)
    k = (at[1] * W + at[0]) * 3
    return tuple(raw[k:k + 3]) if len(raw) == W * H * 3 else None


def near(a, b, t=5): return a is not None and all(abs(x - y) <= t for x, y in zip(a, b))


serial = 0
def cut(number):
    global serial
    end, got = time.monotonic() + 10, None
    while (now := json.loads(http("GET", "/api/status")[1]))["realized_program"] != number:
        # An input that is on Preview already is refused there.
        for what, body in ([] if now["realized_preview"] == number else [("preview", {"input": number})]) + [("cut", {})]:
            serial += 1
            got = http("POST", "/api/switch/" + what, dict(body, idempotency_key="cut-%d" % serial))
            if got[0] != 200: break
        if time.monotonic() > end: fail("cut to %d: %r" % (number, got))
        time.sleep(0.2)


def wire(rgb):
    """RGB as standard definition carries it: limited range, Rec. 601."""
    r, g, b = (v / 255 for v in rgb)
    y = .299 * r + .587 * g + .114 * b
    return (16 + 219 * y, 128 + 224 * (b - y) / 1.772, 128 + 224 * (r - y) / 1.402)


def card(name):
    """The last whole picture that a card was given, as a function from a place to Y, Cb, Cr; and how many there are."""
    raw = decode(["-i", "%s/%s.nut" % (CARDS, name), "-map", "0:v", "-f", "rawvideo", "-pix_fmt", "yuv422p", "-"])
    size = W * H * 2; n = len(raw) // size
    if n == 0: return None, 0
    f = raw[(n - 1) * size:n * size]
    return (lambda x, y: (f[y * W + x], f[W * H + y * (W // 2) + x // 2], f[W * H * 3 // 2 + y * (W // 2) + x // 2])), n


def card_shows(name, wanted, seconds=20):
    """`wanted` maps places to Y, Cb, Cr."""
    seen = {}
    def probe():
        f, n = card(name)
        seen["is"] = {at: f(*at) for at in wanted} if f else None
        return f and all(near(f(*at), v, 4) for at, v in wanted.items())
    end = time.monotonic() + seconds
    while not probe():
        if time.monotonic() > end: fail("card %s got %r, not %r" % (name, seen["is"], wanted))
        time.sleep(0.2)
    return seen["is"]


def pids(text):
    out = []
    for p in filter(str.isdigit, os.listdir("/proc")):
        try:
            words = open("/proc/%s/cmdline" % p, "rb").read().split(b"\0")
            if any(text.encode() in w for w in words) and open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()[0] != "Z": out.append(int(p))
        except OSError: pass
    return out


# ---- a camera that is a pipe -------------------------------------------------
class Camera(threading.Thread):
    def __init__(self):
        super().__init__(daemon=True)
        self.path, self.color, self.on = WORK + "/cam.fifo", RED, True
        os.mkfifo(self.path); self.start()

    def run(self):
        while True:
            try:
                fd = os.open(self.path, os.O_WRONLY)
                at = time.monotonic()
                while True:
                    if self.on:
                        body = bytes(self.color[::-1] + (255,)) * (W * H)
                        while body: body = body[os.write(fd, body):]
                    at = max(at + 1 / FPS, time.monotonic() - 0.2); time.sleep(max(0, at - time.monotonic()))
            except OSError:
                try: os.close(fd)
                except OSError: pass
                time.sleep(0.05)


# ---- the show ----------------------------------------------------------------
def png(path, at):
    chunk = lambda k, d: struct.pack(">I", len(d)) + k + d + struct.pack(">I", zlib.crc32(k + d))
    rows = b"".join(b"\0" + b"".join(bytes(at(x, y)) for x in range(W)) for y in range(H))
    open(path, "wb").write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", W, H, 8, 6, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def make_show():
    subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(BUNDLE + "/assets", exist_ok=True)
    # Solid, half and nothing, side by side.
    png(BUNDLE + "/assets/lower.png", lambda x, y: (240, 200, 20, 255) if x < 100 else (240, 200, 20, 128) if x < 200 else (0, 0, 0, 0))
    whole = json.load(open(BUNDLE + "/project.json")); p = whole["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    device = lambda key: {"Device": {"stable_key": key, "capture": {"width": W, "height": H, "frame_rate": rate}}}
    for row, kind in zip(p["inputs"], (device("camera"), device("card"), {"Image": {"config": {"asset_uri": "asset://lower.png"}}})): row["kind"] = kind
    p["main_mix"] = {"desired_program": p["inputs"][0]["id"], "desired_preview": p["inputs"][1]["id"]}
    json.dump(whole, open(BUNDLE + "/project.json", "w"))


def make_adapters():
    os.makedirs(CARDS); os.makedirs(WORK + "/adapters")
    shutil.copy("tools/e2e/decklink_standin.py", CARDS + "/ffmpeg"); os.chmod(CARDS + "/ffmpeg", 0o755)
    table = {"in-a": {"words": "Stand-in 1", "in": True, "color": "0x%02x%02x%02x" % GREEN}}
    for n in ("pgm", "fill-a", "key-a", "mon", "fill-b", "key-b"): table[n] = {"words": "Stand-in " + n, "in": False, "color": "black"}
    json.dump(table, open(CARDS + "/cards.json", "w"))
    for name, line in (("uvc", "'%s/freemix-adapter-uvc' --source-test '%s/cam.fifo'" % (BIN, WORK)), ("decklink", "'%s/freemix-adapter-decklink' --ffmpeg '%s/ffmpeg'" % (BIN, CARDS))):
        path = "%s/adapters/%s" % (WORK, name)
        open(path, "w").write('#!/bin/sh\nexec %s "$@"\n' % line); os.chmod(path, 0o755)


def serve(*more, camera=True):
    global child
    if not camera:
        whole = json.load(open(BUNDLE + "/project.json"))
        for row in whole["project"]["inputs"][:2]: row["kind"] = "Color"
        json.dump(whole, open(BUNDLE + "/project.json", "w"))
    child = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--port", str(PORT), "--native-media", *more], stdout=open(LOG, "ab"), stderr=subprocess.STDOUT,
                             env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, HOME=WORK))
    end = time.monotonic() + 60
    while http("GET", "/api/status")[0] != 200:
        if child.poll() is not None: fail("the daemon ended with %d" % child.returncode)
        if time.monotonic() > end: fail("the daemon is not ready")
        time.sleep(0.2)


make_show(); make_adapters(); camera = Camera()
bare = subprocess.run([BIN + "/freemix-adapter-decklink", "--ffmpeg", "/usr/bin/ffmpeg", "list"], capture_output=True, text=True)
need(bare.returncode != 0 and "driver" in bare.stderr, "an FFmpeg without DeckLink: %d %r" % (bare.returncode, bare.stderr))
ok("an FFmpeg without DeckLink support is refused with the word `driver`")
modes = [f for f in os.popen("'%s/freemix-adapter-decklink' --ffmpeg '%s/ffmpeg' list 2>&1" % (BIN, CARDS)).read().splitlines()]
need(any("in-a/in,320x180@30:" in m for m in modes) and not any("interlaced" in m for m in modes), "list: %r" % modes)
ok("the list offers each connector with its whole-picture modes, ready to be granted")

S = "%dx%d@%d" % (W, H, FPS)
GRANTS = ["--allow-capture", "1", "--allow-capture", "2", "--device-adapter", "uvc=%s/adapters/uvc" % WORK, "--device-adapter", "dl=%s/adapters/decklink" % WORK,
          "--device-input", "1=uvc/TESTCAM/0,%s:bgra" % S, "--device-input", "2=dl/in-a/sdi,%s:nv12:audio=2" % S,
          "--device-output", "1=dl/pgm/out,%s:nv12:audio=2,program" % S, "--device-output", "2=dl/fill-a/key:key-a,%s:bgra:alpha=straight,graphic:3" % S,
          "--device-output", "3=dl/mon/out,%s:rgba:audio=2,program" % S, "--device-output", "4=dl/fill-b/key:key-b,%s:rgba:alpha=premultiplied,graphic:3" % S]
serve(*GRANTS)
wait("both inputs and four outputs run", 40, lambda: len(ports()) == 6 and all(d["device"]["state"] == "running" for d in ports().values()))
wait("the camera is on Program", 20, lambda: near(program(), RED))
camera.color = BLUE
wait("the camera's next colour is on Program", 20, lambda: near(program(), BLUE))
cut(2)
wait("the card's input is on Program", 20, lambda: near(program(), GREEN))
ok("Program shows the pictures of both adapters")

MID = (W // 2, H // 2)
for name in ("pgm", "mon"): print("   %s Y Cb Cr" % name, card_shows(name, {MID: wire(GREEN)}))
raw = decode(["-i", CARDS + "/pgm.nut", "-map", "0:a", "-f", "f32le", "-ac", "2", "-"])
a = array.array("f"); a.frombytes(raw[:len(raw) // 8 * 8]); left = a[-48000 * 2::2]
def level(freq):
    c = sum(v * math.cos(2 * math.pi * freq * i / 48000) for i, v in enumerate(left)); s = sum(v * math.sin(2 * math.pi * freq * i / 48000) for i, v in enumerate(left))
    return 2 * math.hypot(c, s) / max(1, len(left))
heard, other = level(500), level(730)
print("   sound of the card's input on output 1: 500 Hz", round(heard, 4), ", 730 Hz", round(other, 4))
need(heard > 0.05 and other < heard / 20, "the captured sound does not reach output 1")
ok("outputs 1 and 3 give their cards Program, with the captured sound")

SOLID, HALF, NONE = (50, 90), (150, 90), (260, 90)
gold = (240, 200, 20); half = tuple(v * 128 / 255 for v in gold)
y = lambda alpha: (16 + 219 * alpha / 255, 128, 128)
for which, shade in (("a", gold), ("b", half)):
    print("   key-%s" % which, card_shows("key-" + which, {SOLID: y(255), HALF: y(128), NONE: y(0)}))
    print("   fill-%s" % which, card_shows("fill-" + which, {SOLID: wire(gold), HALF: wire(shade), NONE: wire(BLACK)}))
ok("outputs 2 and 4 give two cards each the fill and its key, straight and premultiplied")

# ---- a killed adapter ----------------------------------------------------------
cut(1); wait("the camera is back on Program", 20, lambda: near(program(), BLUE))
before = {n: port("output", n)["retries"] for n in (1, 2, 3, 4)}
shown = port("output", 1)["presented"]
gaps = []
for turn in range(3):
    alive = wait("the camera's adapter runs", 20, lambda: port("input", 1)["state"] == "running" and pids("--source-test"), 0.02)
    first = port("input", 1)["retries"]
    for p in alive: os.kill(p, signal.SIGKILL)
    began = time.monotonic()
    wait("the loss is seen", 5, lambda: port("input", 1)["retries"] == first + 1, 0.02)
    if turn == 2:
        wait("a lost adapter's input is black", 5, lambda: near(program(), BLACK, 2))
        print("   fault:", port("input", 1)["fault"], "state:", port("input", 1)["state"])
    wait("the adapter comes back", 20, lambda: pids("--source-test"), 0.01)
    gaps.append(round(time.monotonic() - began, 2))
print("   seconds until the next start:", gaps)
need(gaps[0] >= 0.45 and gaps[1] >= 0.95 and gaps[2] >= 1.95, "no growing delay between the starts")
wait("the camera is on Program again", 20, lambda: near(program(), BLUE))
need({n: port("output", n)["retries"] for n in (1, 2, 3, 4)} == before and port("output", 1)["presented"] > shown + 60, "the outputs did not run on")
ok("a killed adapter comes back after 0.5, 1 and 2 seconds, its input is black until then, and no output notices")

# ---- a cable, and a silent camera ------------------------------------------------
cut(2); wait("the card's input is on Program", 20, lambda: near(program(), GREEN))
retries = port("input", 2)["retries"]
open(CARDS + "/in-a.lost", "w").close()
wait("a pulled cable is no signal", 10, lambda: port("input", 2)["signal"] is False)
wait("a pulled cable is black", 10, lambda: near(program(), BLACK, 2))
os.remove(CARDS + "/in-a.lost")
wait("the cable's picture returns", 10, lambda: near(program(), GREEN))
need(port("input", 2)["retries"] == retries, "a pulled cable restarted the adapter")
cut(1); wait("the camera is on Program", 20, lambda: near(program(), BLUE))
camera.on = False
wait("a camera without pictures is no signal", 15, lambda: port("input", 1)["signal"] is False)
wait("a camera without pictures is black", 10, lambda: near(program(), BLACK, 2))
camera.on = True
wait("the camera's pictures return", 15, lambda: near(program(), BLUE))
ok("a pulled cable and a silent camera are black without a restart, and come back by themselves")

# ---- FFmpeg below an adapter dies ------------------------------------------------
owner = [p for p in pids(CARDS + "/ffmpeg") if b"python" in open("/proc/%d/cmdline" % p, "rb").read().split(b"\0")[0] and b"in-a" in open("/proc/%d/cmdline" % p, "rb").read()]
need(len(owner) == 1, "expected one capture process, not %r" % owner)
cut(2)
for p in pids("color=c=0x%02x%02x%02x" % GREEN): os.kill(p, signal.SIGKILL)
wait("the adapter whose FFmpeg died is replaced", 15, lambda: port("input", 2)["retries"] == retries + 1)
wait("its picture returns", 20, lambda: near(program(), GREEN))
ok("an FFmpeg that dies takes only its own connector away, and that comes back")

text = http("GET", "/api/media/status")[1].decode()
need(not any(w in text + open(LOG, errors="replace").read() for w in ("TESTCAM", "in-a", "fill-a", WORK + "/adapters", OPERATOR, VIEWER)), "a device's identity, a path or a token is in the status or the log")
child.send_signal(signal.SIGTERM)
try: code = child.wait(30)
except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")
need(code == 0, "the daemon ended with %d" % code)
end = time.monotonic() + 5
while pids("freemix-adapter-") or pids(CARDS + "/"):
    if time.monotonic() > end: fail("left behind: %r" % [open("/proc/%d/cmdline" % p).read() for p in pids("freemix-adapter-") + pids(CARDS + "/")])
    time.sleep(0.1)
ok("a stopped daemon leaves no adapter and no FFmpeg, and no identity in its log")

# ---- the vendors whose library is not here ----------------------------------------
for name in ("aja", "bluefish"):
    got = subprocess.run([BIN + "/freemix-adapter-" + name, "list"], capture_output=True, text=True)
    need(got.returncode == bare.returncode and "driver" in got.stderr, "%s list: %d %r" % (name, got.returncode, got.stderr))
serve("--device-adapter", "aja=%s/freemix-adapter-aja" % BIN, "--device-adapter", "blue=%s/freemix-adapter-bluefish" % BIN,
      "--device-output", "1=aja/card/sdi1,%s:bgra,program" % S, "--device-output", "2=blue/card/sdi1,%s:bgra,program" % S, camera=False)
for n in (1, 2): wait("output %d is refused" % n, 15, lambda: port("output", n)["fault"] == "driver")
need(http("GET", "/api/status")[0] == 200, "the show stopped")
child.send_signal(signal.SIGTERM); need(child.wait(30) == 0, "the daemon ended with %d" % child.returncode)
ok("the AJA and Bluefish444 programs shake hands and refuse with the word `driver`; the show runs on")
print("PASS adapter_daemon", flush=True)
os._exit(0)
