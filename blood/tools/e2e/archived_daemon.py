"""The story behind archived_daemon.sh."""
import json, os, secrets, signal, socket, struct, subprocess, sys, threading, time, urllib.request
from program_film import whole_film

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
BUNDLE, RECORD, TOKEN = WORK + "/old.freemix", WORK + "/old.mkv", secrets.token_hex(32)
FAILED, CALLS = [], []
W, H, FPS = 320, 180, 25
DARK, TEAL = (16, 32, 48), (0, 128, 128)


def check(name, good, detail=""):
    print("%s %s%s" % ("PASS" if good else "FAIL", name, " | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return bool(good)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def trap():
    """A server that notes every caller."""
    s = socket.create_server(("127.0.0.1", 0))

    def run():
        while True:
            try:
                peer = s.accept()[0]
            except OSError:
                return
            CALLS.append(peer.getpeername())
            peer.close()
    threading.Thread(target=run, daemon=True).start()
    return s


def cli(*words):
    r = subprocess.run([BIN + "/freemix-cli", *map(str, words)], capture_output=True, text=True, timeout=60)
    return r.returncode, r.stdout, r.stderr


def tag(kind, body):
    return struct.pack("<H", kind * 64 + len(body)) + body if len(body) < 63 else struct.pack("<HI", kind * 64 + 63, len(body)) + body


def box_movie(url):
    """A Flash movie of 320 by 180: a dark box in the upper half, then a frame action that opens `url`."""
    bits = lambda text: bytes(int(text[i:i + 8].ljust(8, "0"), 2) for i in range(0, len(text), 8))
    num = lambda value, size: format(value & ((1 << size) - 1), "0%db" % size)
    rect = lambda w, h: bits(num(15, 5) + num(0, 15) + num(w * 20, 15) + num(0, 15) + num(h * 20, 15))
    straight = lambda flat, value: "11" + num(13, 4) + "0" + ("0" if flat else "1") + num(value * 20, 15)
    # A style change: fill style 1 on the right, and no move from the corner.
    edges = num(1, 4) + num(0, 4) + "0" + "00100" + "1" + straight(True, W) + straight(False, H // 2) + straight(True, -W) + straight(False, -H // 2) + "000000"
    shape = struct.pack("<H", 1) + rect(W, H // 2) + b"\x01\x00" + bytes(DARK) + b"\x00" + bits(edges)
    action = b"\x83" + struct.pack("<H", len(url) + 2) + url.encode() + b"\0\0" + b"\0"
    body = rect(W, H) + struct.pack("<HH", FPS * 256, 1) + tag(9, b"\xff\xff\xff") + tag(2, shape) + tag(26, b"\x06" + struct.pack("<HH", 1, 1) + b"\x00") + tag(12, action) + tag(1, b"") + tag(0, b"")
    return b"FWS\x08" + struct.pack("<I", len(body) + 8) + body


def api(port, path, body=None):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (port, path), data=None if body is None else json.dumps(body).encode(),
                               headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})
    with urllib.request.urlopen(q, timeout=10) as r:
        return json.load(r)


def main():
    door = trap()
    away = "http://127.0.0.1:%d" % door.getsockname()[1]
    os.makedirs(WORK + "/art")
    title, movie, video = WORK + "/art/Lower Third.xaml", WORK + "/art/box.swf", WORK + "/art/clip.flv"
    with open(title, "w") as f:
        f.write("""<UserControl x:Class="Old.Title" Loaded="Go" xmlns="http://schemas.microsoft.com/winfx/2006/xaml/presentation" xmlns:x="http://schemas.microsoft.com/winfx/2006/xaml" xmlns:my="clr-namespace:Old;assembly=Old" Width="%d" Height="%d">
<Canvas><x:Code>System.Net.WebClient().DownloadString("%s/code");</x:Code><my:Ticker Feed="%s/feed"/><MediaElement Source="%s/a.wmv"/>
<Rectangle Canvas.Top="%d" Width="%d" Height="%d" Fill="Teal"/><Image x:Name="Logo" Source="%s/logo.png" Width="8" Height="8"/><TextBlock x:Name="Headline" Text="" FontSize="20"/></Canvas></UserControl>""" % (W, H, away, away, away, H // 2, W, H // 2, away))
    with open(movie, "wb") as f:
        f.write(box_movie(away + "/movie"))
    # As Flash 7 played it: Sorenson H.263 and MP3.
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "color=red:s=%dx%d:r=%d:d=20" % (W, H, FPS), "-f", "lavfi", "-i", "sine=880:r=44100:d=20", "-c:v", "flv1", "-b:v", "900k", "-c:a", "libmp3lame", video], check=True)

    check("a new project", cli("new", BUNDLE)[0] == 0)
    with open(BUNDLE + "/project.json") as f:
        whole = json.load(f)
    p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    next(r for r in p["inputs"] if r["id"]["value"] == 1)["kind"] = "Color"
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    row = json.loads(json.dumps(next(r for r in p["inputs"] if r["id"]["value"] == 1)))
    row.update(id={"value": 30}, name="Flash video", kind={"Media": {"asset_uri": "asset://clip.flv"}})
    p["inputs"].append(row)
    p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": 30}))
    with open(BUNDLE + "/project.json", "w") as f:
        json.dump(whole, f)
    os.makedirs(BUNDLE + "/assets", exist_ok=True)
    os.link(video, BUNDLE + "/assets/clip.flv")

    code, said, wrong = cli("archived-import", BUNDLE, title, "--id", 20, "--canvas", "%dx%d" % (W, H))
    check("the WPF title is imported", code == 0, (wrong or said).strip()[:200])
    for what, word in (("its code", "program code"), ("its class", "program class"), ("its event handler", "event handler"), ("its control", "Ticker"), ("its video", "MediaElement"), ("its picture from outside", "reference to something outside")):
        check("the report names " + what, word in said, next((l for l in said.splitlines() if word in l), said[:300]))
    check("the outside address is in no report", away not in said)
    code, said, wrong = cli("archived-import", BUNDLE, movie, "--id", 21, "--canvas", "%dx%d" % (W, H))
    check("the Flash movie is imported", code == 0, (wrong or said).strip()[:300])
    check("the report names its program", any(w in said.lower() for w in ("action", "script", "program")), said.strip()[:400])
    code, said, wrong = cli("archived-report", video)
    check("the Flash video is reported as something to play", code == 0 and "as a video input" in said, said.strip()[:300])
    kept = "".join(open(os.path.join(at, n), errors="replace").read() for at, _, names in os.walk(BUNDLE) for n in names if not n.endswith((".flv", ".png")))
    check("nothing in the project points outside or holds the code", away not in kept and "WebClient" not in kept and "Ticker" not in kept)

    port = free_port()
    log = open(WORK + "/daemon.log", "w")
    d = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--port", str(port), "--native-media", "--record-program", RECORD], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                         env=dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=WORK, FREEMIX_OPERATOR_TOKEN=TOKEN))
    try:
        for _ in range(150):
            try:
                api(port, "/api/status")
                break
            except OSError:
                if d.poll() is not None:
                    raise SystemExit("FAIL the daemon ended: " + open(log.name).read()[-1500:])
                time.sleep(0.2)
        api(port, "/api/record/start", {})
        time.sleep(2)
        for number in (20, 21, 30):
            api(port, "/api/switch/preview", {"input": number})
            time.sleep(1)
            api(port, "/api/switch/cut", {})
            time.sleep(3)
        api(port, "/api/record/stop", {})
        time.sleep(2)
        d.send_signal(signal.SIGTERM)
        check("the daemon ends", d.wait(30) == 0)
    finally:
        if d.poll() is None:
            d.kill()

    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", whole_film(RECORD), "-map", "0:v:0", "-vf", "fps=5,scale=32:18:flags=area", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True).stdout
    size = 32 * 18 * 3
    near = lambda got, want: max(abs(a - b) for a, b in zip(got, want)) <= 12
    pixel = lambda n, y: tuple(raw[n * size + (y * 32 + 16) * 3:][:3])
    seen = [(pixel(n, 4), pixel(n, 13)) for n in range(len(raw) // size)]
    count = lambda top, low: sum(near(a, top) and near(b, low) for a, b in seen)
    print("  info pictures over time: " + " ".join("%s/%s" % pair for i, pair in enumerate(seen) if i == 0 or pair != seen[i - 1])[:700], flush=True)
    check("Program shows the title's box below and nothing above", count((0, 0, 0), TEAL) >= 12, "%d of %d pictures" % (count((0, 0, 0), TEAL), len(seen)))
    check("Program shows the movie's box above", count(DARK, (0, 0, 0)) + count(DARK, (255, 255, 255)) >= 12, count(DARK, (0, 0, 0)))
    check("Program shows the Flash video", count((254, 0, 0), (254, 0, 0)) >= 12, count((254, 0, 0), (254, 0, 0)))
    sound = subprocess.run(["ffmpeg", "-v", "info", "-i", RECORD, "-map", "0:a:0", "-af", "volumedetect", "-f", "null", "-"], capture_output=True, text=True).stderr
    peak = next((float(l.split("max_volume:")[1].split()[0]) for l in sound.splitlines() if "max_volume" in l), -99)
    check("and plays its sound", peak > -30, "%.1f dBFS" % peak)
    check("nobody called the address in the files", not CALLS, CALLS)
    return 1 if FAILED else 0


sys.exit(main())
