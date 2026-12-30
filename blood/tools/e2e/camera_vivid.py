"""The judge of camera_vivid.sh: python3 camera_vivid.py BIN WORK RANGE_NODE INTERLACED_NODE. Exit 77: no v4l2-ctl."""
import json, os, re, secrets, shutil, signal, socket, subprocess, sys, time, urllib.error, urllib.request
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

BIN, WORK, RANGE, WOVEN = sys.argv[1:5]
# The size of a PAL camera, so that nothing is scaled between the camera and the recording: scaling would blur the combs.
W, H, FPS = 720, 576, 25
TOKENS = {r: secrets.token_hex(24) for r in ("OPERATOR", "VIEWER", "ADMIN")}
SHOW, LOG = WORK + "/show.freemix", WORK + "/daemon.log"
DAEMON = None
ENDING = False


def say(text):
    print(text, flush=True)


def need(ok, what, seen=""):
    if not ok:
        raise SystemExit("  not so: %s\n    seen: %s" % (what, str(seen)[:2400]))
    say("  ok: " + what)


def out(*args, limit=60):
    r = subprocess.run(args, stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=limit)
    return r.returncode, r.stdout + r.stderr


# ---- the driver alone --------------------------------------------------------
def ffmpeg_meets_the_driver():
    """What FFmpeg lists, and whether it opens a size out of the range with the options that the daemon gives it."""
    _, listed = out("ffmpeg", "-hide_banner", "-nostdin", "-f", "v4l2", "-list_formats", "all", "-i", RANGE)
    say("---- what FFmpeg lists of the first camera\n" + "\n".join(listed.splitlines()[:12]))
    need(re.search(r"\{\d+-\d+, \d+\}x\{\d+-\d+, \d+\}", listed), "the driver lists a range of sizes", listed)
    code, said = out("ffmpeg", "-hide_banner", "-nostdin", "-f", "v4l2", "-input_format", "uyvy422", "-video_size", "960x540", "-framerate", "60", "-i", RANGE,
                     "-frames:v", "10", "-f", "null", "-")
    need(code == 0 and "uyvy422" in said and "960x540" in said, "FFmpeg opens 960x540 in uyvy422 out of that range", said[-1200:])
    code, said = out("ffmpeg", "-hide_banner", "-nostdin", "-v", "debug", "-f", "v4l2", "-i", WOVEN, "-frames:v", "2", "-f", "null", "-")
    need(code == 0 and "using the interlaced mode" in said, "the second camera is interlaced", said[-1200:])


def driver_offers():
    """What the daemon will read. Without a range or an interlaced mode there is nothing to judge."""
    _, report = out("v4l2-ctl", "--device", RANGE, "--all", "--list-formats-ext")
    lines = report.splitlines()
    at = next((i for i, line in enumerate(lines) if "ENUM_FMT" in line), 0)
    say("---- what v4l2-ctl prints of the first camera\n" + "\n".join(lines[at:at + 10]))
    need(re.search(r"^\s*Size: Stepwise \d+x\d+ - \d+x\d+ with step \d+/\d+\s*$", report, re.M), "the driver lists a range of sizes in the words that the daemon reads", report[-1200:])
    need("Size: Discrete" not in report, "and no single size beside it")
    _, form = out("v4l2-ctl", "--device", WOVEN, "--get-fmt-video")
    say("---- the second camera\n" + form.rstrip())
    need(re.search(r"^\s*Field\s*: Interlaced", form, re.M) and "%d/%d" % (W, H) in form, "the driver sends interlaced pictures of %dx%d" % (W, H), form)


def opened(node):
    """(width, height, packing) that the driver is set to now, by whoever opened it last."""
    _, form = out("v4l2-ctl", "--device", node, "--get-fmt-video")
    size, packing = re.search(r"Width/Height\s*: (\d+)/(\d+)", form), re.search(r"Pixel Format\s*: '(....)'", form)
    need(size and packing, "v4l2-ctl tells the mode of %s" % node, form)
    return int(size[1]), int(size[2]), packing[1]


# ---- the daemon --------------------------------------------------------------
def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


HTTP, CONTROL = port(), port()


def tail(size=2500):
    return open(LOG, errors="replace").read()[-size:] if os.path.exists(LOG) else ""


def ask(path, role="VIEWER", body=None):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (HTTP, path), data=None if body is None else json.dumps(body).encode(), method="GET" if body is None else "POST",
                               headers={"Authorization": "Bearer " + TOKENS[role], "Content-Type": "application/json"})
    with urllib.request.urlopen(q, timeout=5) as r:
        text = r.read()
    return json.loads(text) if body is None else None


def cli(*words):
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % CONTROL, *map(str, words)], env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKENS["ADMIN"]),
                       stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=60)
    if r.returncode:
        raise SystemExit("  %s: exit %d %s\n%s" % (" ".join(map(str, words)), r.returncode, (r.stdout + r.stderr)[-600:], tail()))
    return r.stdout


def until(what, test, seconds=20):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        if DAEMON.poll() is not None:
            raise SystemExit("  the daemon ended: " + tail())
        if test():
            return say("  ok: " + what)
        time.sleep(0.1)
    raise SystemExit("  not in time: %s\n    inputs: %s\n%s" % (what, json.dumps(ask("/api/media/status").get("inputs"))[:1500], tail()))


def start():
    global DAEMON
    subprocess.run([BIN + "/freemix-cli", "new", SHOW], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(SHOW + "/project.json"))
    p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    json.dump(whole, open(SHOW + "/project.json", "w"))
    for folder in ("home", "station"):
        os.makedirs(WORK + "/" + folder, 0o700, exist_ok=True)
    env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=TOKENS["OPERATOR"], FREEMIX_VIEWER_TOKEN=TOKENS["VIEWER"], FREEMIX_ADMIN_TOKEN=TOKENS["ADMIN"])
    DAEMON = subprocess.Popen([BIN + "/freemixd", "serve", SHOW, "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL, "--native-media",
                               "--record-program", WORK + "/take.mkv", "--record-codec", "ffv1", "--admissions", WORK + "/station/admissions.json"],
                              env=env, stdin=subprocess.DEVNULL, stdout=open(LOG, "a"), stderr=subprocess.STDOUT)

    def up():
        try:
            return ask("/api/media/status")
        except OSError:
            return None
    until("the daemon is up", up, 60)


def stop():
    """Ends the daemon, by force after a minute, or after 4 s when this script was told to end: then little time is left."""
    if DAEMON and DAEMON.poll() is None:
        DAEMON.send_signal(signal.SIGTERM)
        try:
            DAEMON.wait(4 if ENDING else 60)
        except subprocess.TimeoutExpired:
            DAEMON.kill()
            DAEMON.wait()


def row(number):
    return next((r for r in ask("/api/media/status")["inputs"] if r["input"] == number), {})


def frames(number):
    return (row(number).get("capture") or {}).get("frames", 0)


def admit(name, *words):
    text = cli("source", "admit", name, "camera", *words)
    found = re.search(r'source id=(\d+) name="%s" kind=camera state=ready.*' % name, text)
    need(found, "%s is admitted" % name, text)
    say("    " + found[0])
    return int(found[1])


def show(number, name, admission):
    cli("input", "add", number, name, "admission:%d" % admission)
    until("%s gives pictures" % name, lambda: frames(number) > 10)
    line = [x for x in open(LOG, errors="replace") if "input %d: camera asked for" % number in x]
    need(line, "the daemon's log says how it opened %s" % name, tail())
    say("    " + line[-1].strip())
    return line[-1].strip()


def readers():
    """The command lines of the FFmpegs that the daemon runs on a camera."""
    found = []
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            words = open("/proc/%s/cmdline" % pid, "rb").read().decode(errors="replace").split("\0")
        except OSError:
            continue
        if os.path.basename(words[0]) == "ffmpeg" and "v4l2" in words:
            found.append(words)
    return found


def take(number):
    for kind, body in (("preview", {"input": number}), ("cut", {})):
        body["idempotency_key"] = "vivid-" + secrets.token_hex(8)
        try:
            ask("/api/switch/" + kind, "OPERATOR", body)
        except urllib.error.HTTPError as e:
            if e.code == 409 and kind == "preview":
                continue  # a cut swaps the buses, so it is there already
            raise SystemExit("  %s %s: %d %s" % (kind, number, e.code, e.read()[:300]))


def combs(path):
    """How far a line sticks out from both its neighbours, on average over the picture: 0 for whole pictures of upright bars. The
    pattern moves sideways, and in an interlaced picture the lines of the later field are further on. The median of the pictures."""
    r = subprocess.run(["ffmpeg", "-v", "error", "-nostdin", "-ss", "1", "-i", path, "-frames:v", "9", "-vf", "format=gray", "-f", "rawvideo", "-"], capture_output=True, timeout=120)
    size, sums = W * H, []
    need(len(r.stdout) >= 5 * size, "the recording has pictures", r.stderr[-400:])
    for n in range(len(r.stdout) // size):
        f, total, count = r.stdout[n * size:(n + 1) * size], 0, 0
        # Below the text that the driver writes at the top.
        for y in range(H // 2, H // 2 + 100):
            up, own, down = f[(y - 1) * W:y * W], f[y * W:(y + 1) * W], f[(y + 1) * W:(y + 2) * W]
            for a, b, c in zip(up, own, down):
                total += max(0, min(b - a, b - c), min(a - b, c - b))
            count += W
        sums.append(total / count)
    return sorted(sums)[len(sums) // 2]


def recorded(number, name):
    """The combs of an input on Program, from a recording of its own."""
    take(number)
    before = set(os.listdir(WORK))
    cli("record", "start", "1", "--wait", "--timeout-ms", "20000")
    time.sleep(4)
    cli("record", "stop", "1", "--wait", "--timeout-ms", "30000")
    made = [x for x in set(os.listdir(WORK)) - before if x.endswith(".mkv")]
    need(len(made) == 1, "one file was recorded", made)
    path = whole_film(WORK + "/" + made[0])
    os.rename(path, WORK + "/" + name + ".mkv")
    return combs(WORK + "/" + name + ".mkv")


def judge():
    ffmpeg_meets_the_driver()
    if not shutil.which("v4l2-ctl"):
        say("  the daemon was NOT tried: it finds cameras with v4l2-ctl, which is not installed")
        return 77
    driver_offers()
    # Another mode than the one that is asked for below: the driver keeps the last one.
    out("v4l2-ctl", "--device", RANGE, "--set-fmt-video=width=1280,height=720,pixelformat=YUYV")
    need(opened(RANGE) == (1280, 720, "YUYV"), "the first camera stands in another mode", opened(RANGE))
    code, said = out("v4l2-ctl", "--device", WOVEN, "--set-ctrl", "horizontal_movement=6")
    need(code == 0, "the second camera's pattern moves", said)
    start()

    say("---- a range of sizes")
    line = show(21, "Range", admit("Range", "v4l2:platform:vivid-000#vivid", "960x540@60", "format=uyvy422"))
    need(line.endswith("opens at 960x540 at 60 in uyvy422, the format saved with the input") and "at a rate it does not say" in line, "the log names the range, the size and the format")
    need(opened(RANGE) == (960, 540, "UYVY"), "the driver was set to the chosen size and format", opened(RANGE))

    say("---- interlaced pictures")
    key = "v4l2:platform:vivid-001#vivid"
    plain = admit("Plain", key, "%dx%d@%d" % (W, H, FPS))
    show(22, "Plain", plain)
    need(not any("dif=mode" in w for r in readers() for w in r), "without a scan mode nothing is deinterlaced")
    woven = recorded(22, "plain")
    # A camera serves one program at a time.
    take(21)
    cli("input", "close", 22)
    until("the camera is let go", lambda: not any(WOVEN in r for r in readers()))
    cli("source", "revoke", plain)
    show(23, "Fields", admit("Fields", key, "%dx%d@%d" % (W, H, FPS), "scan=tff"))
    own = [w for r in readers() if WOVEN in r for w in r if "dif=mode" in w]
    need(own and ":parity=tff:" in own[0], "with scan=tff the camera's reader deinterlaces, top field first", own)
    whole = recorded(23, "fields")
    say("  RESULT combs: %.3f as the camera sends them, %.3f with scan=tff" % (woven, whole))
    # Nobody has seen these numbers yet. The driver moves a field by 12 pixels, so without a scan mode combs are certain.
    need(woven > 0.2, "the camera's pictures are combed without a scan mode, so there is something to judge", woven)
    need(whole < woven / 4, "with it the combs are gone", (woven, whole))
    stop()
    need(DAEMON.returncode == 0, "the daemon stops by itself", tail())
    return 0


def told_to_end(number, _):
    """The first TERM or HUP counts. A second one must not break off the end of the daemon, which has the cameras open."""
    global ENDING
    ENDING = True
    for each in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(each, signal.SIG_IGN)
    sys.exit(128 + number)


for each in (signal.SIGTERM, signal.SIGHUP):
    signal.signal(each, told_to_end)
try:
    code = judge()
finally:
    try:
        stop()
    except SystemExit:
        stop()
        raise
sys.exit(code)
