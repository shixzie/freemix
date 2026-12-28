"""What the browser_*.py scripts stand on: a page server, a canary, the daemon and picture checks."""
import http.server, json, os, re, secrets, signal, socket, struct, subprocess, sys, threading, time, urllib.error, urllib.request

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
STATE = os.environ["XDG_STATE_HOME"] + "/freemix/pages"
UNIT = os.environ.get("BROWSER_UNIT", "")
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
FAILED, NUMBERS = [], []
W, H = 1920, 1080


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail)[:500] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return bool(good)


def note(name, value):
    NUMBERS.append("%s=%s" % (name, value))


def until(test, seconds=20, step=0.05):
    end = time.time() + seconds
    while time.time() < end:
        got = test()
        if got:
            return got
        time.sleep(step)
    return test()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Canary:
    """A port no page may reach. It notes everyone who does."""

    def __init__(self):
        self.calls = 0
        self.s = socket.socket()
        self.s.bind(("127.0.0.1", 0))
        self.s.listen(16)
        self.port = self.s.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            c, _ = self.s.accept()
            self.calls += 1
            c.close()


class Pages:
    """The web server of the pages. `asked` lists every request it saw."""

    def __init__(self, bodies, address="127.0.0.1", port=0):
        pages = self
        self.bodies, self.asked = bodies, []

        class Handler(http.server.BaseHTTPRequestHandler):
            protocol_version = "HTTP/1.1"

            def do_GET(self):
                path = self.path.split("?")[0]
                earlier = sum(1 for a in pages.asked if a[0].split("?")[0] == path)
                pages.asked.append((self.path, self.headers.get("Cookie") or "", time.time()))
                made = pages.bodies.get(path)
                status, head = 200, {}
                body = made(earlier, self) if callable(made) else made
                if body is None:
                    status, body = 404, "nothing here"
                if isinstance(body, tuple):
                    status, head, body = body
                kind = "text/html; charset=utf-8"
                if isinstance(body, bytes):
                    kind = "video/webm"
                    span = re.match(r"bytes=(\d+)-(\d*)$", self.headers.get("Range") or "")
                    if span:
                        first, last = int(span[1]), int(span[2] or len(body) - 1)
                        status, head = 206, {"Content-Range": "bytes %d-%d/%d" % (first, last, len(body)), "Accept-Ranges": "bytes"}
                        body = body[first:last + 1]
                else:
                    body = body.encode()
                self.send_response(status)
                self.send_header("Content-Type", head.pop("Content-Type", kind))
                self.send_header("Content-Length", str(len(body)))
                for k, v in head.items():
                    self.send_header(k, v)
                self.end_headers()
                try:
                    self.wfile.write(body)
                except OSError:
                    pass

            def log_message(self, *a):
                pass

        self.server = http.server.ThreadingHTTPServer((address, port), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def url(self, path):
        return "http://127.0.0.1:%d%s" % (self.port, path)

    def seen(self, path):
        return [a for a in self.asked if a[0].split("?")[0] == path]


def bundle(name, pages, rate=30):
    """A new 1080p project: `pages` maps an input ID to its address."""
    path = "%s/%s.freemix" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    with open(path + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": rate, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    here = {row["id"]["value"] for row in p["inputs"]}
    for number in sorted(set(pages) - here):
        row = json.loads(json.dumps(p["inputs"][0]))
        row.update(id={"value": number}, name="Page %d" % number)
        p["inputs"].append(row)
        strip = json.loads(json.dumps(p["input_audio_strips"][0]))
        strip["input"] = {"value": number}
        p["input_audio_strips"].append(strip)
    for row in p["inputs"]:
        number = row["id"]["value"]
        if number in pages:
            row["kind"] = {"NetworkStream": {"config": {
                "url": pages[number], "transport": "Auto", "mode": "Caller", "jitter_ms": 0, "reconnect_attempts": 0, "reconnect_delay_ms": 100,
                "timeout_ms": 0, "stream_id": None, "stream_key": None, "passphrase": None, "loss_slate": True}}}
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    with open(path + "/project.json", "w") as f:
        json.dump(whole, f)
    return path


class Daemon:
    count = 0

    def __init__(self, path, pages, *words, options="interactive,private", build=None):
        """With `build` the ports are known at once, and `begin` starts it."""
        Daemon.count += 1
        self.http, self.control, self.keys = free_port(), free_port(), 0
        self.begin = lambda: self.start(*(build(self) if build else (path, pages)), words, options)
        if not build:
            self.begin()

    def start(self, path, pages, words, options):
        """`UNIT` is the control group of a service: freemixd then starts in it, through the start script."""
        self.path = path
        env = dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER)
        first, enter = [BIN + "/freemixd", "serve", path], None
        if UNIT:
            state = os.environ["XDG_STATE_HOME"]
            with open(state + "/tokens", "w") as f:
                f.write("FREEMIX_OPERATOR_TOKEN=%s\nFREEMIX_VIEWER_TOKEN=%s\nFREEMIX_ADMIN_TOKEN=%s\n" % (OPERATOR, VIEWER, secrets.token_hex(32)))
            first, env["FREEMIX_SHOW"] = [os.path.dirname(BIN) + "/lib/freemix/start", state], path

            def enter():
                with open(UNIT + "/cgroup.procs", "w") as f:
                    f.write("0")
        line = [*first, "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                "--native-media", "--browser-helper", BIN + "/freemix-browser"]
        for number, url in pages.items():
            wanted = options(number) if callable(options) else options
            line += ["--allow-network-input", str(number), "--allow-browser", "%d=%s" % (number, url), "--browser-options", "%d=%s" % (number, wanted)]
        self.log = open("%s/daemon%d.log" % (WORK, Daemon.count), "w")
        self.p = subprocess.Popen(line + list(map(str, words)), stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=env, preexec_fn=enter)
        if not until(lambda: self.p.poll() is not None or self.ask("/api/status"), 60) or self.p.poll() is not None:
            print(self.text()[-3000:])
            check("the daemon starts", False)
            finish(self)

    def text(self):
        with open(self.log.name, errors="replace") as f:
            return f.read()

    def fetch(self, path, body=None):
        q = urllib.request.Request("http://127.0.0.1:%d%s" % (self.http, path), headers={"Authorization": "Bearer " + OPERATOR})
        if body is not None:
            q.data = json.dumps(body).encode()
            q.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(q, timeout=10) as r:
                return r.read()
        except urllib.error.HTTPError as e:
            print("  %s: %d %s" % (path, e.code, e.read()[:200]))
        except OSError:
            pass
        return None

    def ask(self, path, body=None):
        got = self.fetch(path, body)
        return json.loads(got or b"{}") if got is not None else None

    def do(self, path, **body):
        self.keys += 1
        return self.ask(path, dict(body, idempotency_key="page-%d" % self.keys))

    def feed(self, number):
        for row in (self.ask("/api/media/status") or {}).get("inputs", []):
            if row["input"] == number:
                return row
        return {}

    def live(self, number, seconds=30):
        return until(lambda: self.feed(number).get("state") == "playing" and self.feed(number), seconds)

    def cut(self, number):
        self.do("/api/switch/preview", input=number)
        self.do("/api/switch/cut")

    def cli(self, *words, typed=None):
        """(exit code, stdout, stderr) of the real CLI"""
        r = subprocess.run([BIN + "/freemix-cli", *words], input=typed, capture_output=True, text=True, timeout=60,
                           env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR))
        return r.returncode, r.stdout, r.stderr

    def page(self, number, *words, typed=None):
        return self.cli("remote", "127.0.0.1:%d" % self.control, "browser", str(number), *words, typed=typed)

    def agent(self, method, args, *words):
        code, out, err = self.cli("agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % self.control, *words)
        return json.loads(out if code == 0 else err or "{}"), code

    def picture(self):
        """Program as a list-free RGB lookup, from the monitor."""
        got = self.fetch("/api/monitor/program")
        if not got:
            return None
        raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "-", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "%dx%d" % (W, H), "-sws_flags", "neighbor", "-"],
                             input=got, capture_output=True).stdout
        return (lambda x, y: tuple(raw[(y * W + x) * 3:(y * W + x) * 3 + 3])) if len(raw) == W * H * 3 else None

    def pixel(self, x, y):
        p = self.picture()
        return p(x, y) if p else None

    def stop(self, sig=signal.SIGTERM, seconds=40):
        if self.p.poll() is None:
            self.p.send_signal(sig)
        try:
            return self.p.wait(seconds)
        except subprocess.TimeoutExpired:
            self.p.kill()
            return None


RUN = WORK + "/run"
SESSION = {"XDG_RUNTIME_DIR": RUN, "DBUS_SESSION_BUS_ADDRESS": "unix:path=" + RUN + "/bus"}
HUM = "<!doctype html><body style='margin:0;background:#0000ff'><script>const c=new AudioContext(),o=c.createOscillator(),g=c.createGain();g.gain.value=.5;o.frequency.value=440;o.connect(g).connect(c.destination);o.start()</script>"


def pactl(*words):
    r = subprocess.run(["pactl", *words], capture_output=True, text=True, timeout=10)
    return r.stdout.strip() if r.returncode == 0 else ""


def outputs():
    return [r.split("\t")[1] for r in pactl("list", "short", "sinks").splitlines() if "\t" in r]


def hears(name):
    """Starts to listen to a source; the result stops and gives its samples, 48,000 a second"""
    p = subprocess.Popen(["parec", "--raw", "--format=float32le", "--rate=48000", "--channels=1", "--latency-msec=20", "--device=" + name], stdout=subprocess.PIPE)

    def end():
        p.terminate()
        got = p.stdout.read()
        p.wait()
        return struct.unpack("<%df" % (len(got) // 4), got[:len(got) // 4 * 4])
    return end


def session():
    os.makedirs(RUN, 0o700, exist_ok=True)
    os.environ.update(SESSION)
    out = []
    # The other server that desktops have: PulseAudio itself, with nothing of PipeWire.
    pulse = [(["pulseaudio", "-n", "--daemonize=no", "--exit-idle-time=-1", "--use-pid-file=no", "-L", "module-native-protocol-unix socket=" + RUN + "/pulse/native",
               "-L", "module-null-sink sink_name=desk"], RUN + "/pulse/native")]
    if os.environ.get("BROWSER_SOUND_SERVER") == "pulseaudio":
        os.makedirs(RUN + "/pulse", 0o700, exist_ok=True)
    for words, ready in pulse if os.environ.get("BROWSER_SOUND_SERVER") == "pulseaudio" else ((["dbus-daemon", "--session", "--nofork", "--address=unix:path=" + RUN + "/bus"], RUN + "/bus"),
                         (["pipewire"], RUN + "/pipewire-0"), (["wireplumber"], None), (["pipewire-pulse"], RUN + "/pulse/native")):
        out.append(subprocess.Popen(words, stdout=open("%s/%s.log" % (WORK, words[0]), "w"), stderr=subprocess.STDOUT))
        if ready:
            until(lambda: os.path.exists(ready), 10)
    check("a sound server runs", until(lambda: "Server Name" in pactl("info"), 10), pactl("info")[-400:])
    note("sound_server", "_".join(next((l.split(":", 1)[1] for l in pactl("info").splitlines() if l.startswith("Server Name")), "none").split()))
    return out


def near(a, b, off=24):
    return a is not None and all(abs(x - y) <= off for x, y in zip(a, b))


def processes():
    """pid -> (parent, CPU seconds, private MiB, shared MiB, command)"""
    out, page = {}, os.sysconf("SC_PAGE_SIZE") / 2**20
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            with open("/proc/%s/stat" % name) as f:
                row = f.read().rsplit(") ", 1)[1].split()
            with open("/proc/%s/statm" % name) as f:
                pages = f.read().split()
            with open("/proc/%s/cmdline" % name) as f:
                words = f.read().replace("\0", " ")
            out[int(name)] = (int(row[1]), (int(row[11]) + int(row[12])) / os.sysconf("SC_CLK_TCK"),
                              (int(pages[1]) - int(pages[2])) * page, int(pages[2]) * page, words)
        except (OSError, IndexError):
            pass
    return out


def below(table, root):
    out, more = [root], True
    while more:
        extra = [p for p, row in table.items() if row[0] in out and p not in out]
        out += extra
        more = bool(extra)
    return out


def engine(number, table=None):
    """(helper, Chromium, renderers) of an input, by its profile folder"""
    table = table or processes()
    for pid, row in table.items():
        if "--type=" not in row[4] and STATE in row[4] and "/input-%d " % number in row[4] and "--remote-debugging-pipe" in row[4] and table.get(row[0], (0, 0, 0, 0, ""))[4].count("--freemix-browser-protocol"):
            return row[0], pid, [p for p in below(table, pid) if "--type=renderer" in table[p][4]]
    return None


def profiles():
    """The folder of every page that has one now"""
    return [os.path.join(STATE, a, b) for a in (os.listdir(STATE) if os.path.isdir(STATE) else []) for b in os.listdir(os.path.join(STATE, a))]


def browser_files(root):
    """Files under `root` that only a browser makes"""
    marks = ("Cookies", "Local State", "Login Data", "Preferences", "Local Storage", "Service Worker", "SingletonLock")
    return [os.path.join(at, n) for at, folders, files in os.walk(root) for n in folders + files if n in marks]


def decode(path, bits_count=24):
    """The counter of boxes along Program's top edge in each recorded picture, with a few pixels beside it"""
    size = W * H * 3
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], stdout=subprocess.PIPE)
    out = []
    while True:
        raw = p.stdout.read(size)
        if len(raw) < size:
            break
        at = lambda x, y: tuple(raw[(y * W + x) * 3:(y * W + x) * 3 + 3])
        bits = [at(n * 80 + 40, 40)[1] for n in range(bits_count)]
        good = all(v < 60 or v > 195 for v in bits)
        out.append((sum((v > 128) << i for i, v in enumerate(bits)) if good else None, at(350, 550), at(350, 900)))
    p.wait()
    return out


def finish(*daemons):
    for d in daemons:
        d.stop(signal.SIGKILL, 5)
    if NUMBERS:
        print("NUMBERS " + " ".join(NUMBERS))
    if FAILED:
        print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)))
        for d in daemons:
            print(d.text()[-1500:])
        sys.exit(1)
    print("PASS all")
    sys.exit(0)
