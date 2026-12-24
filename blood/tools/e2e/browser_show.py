"""What browser_input.py stands on: a page server, a canary, the daemon and picture checks."""
import http.server, json, os, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.error, urllib.request

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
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

    def __init__(self, bodies):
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
                body = body.encode()
                self.send_response(status)
                self.send_header("Content-Type", "text/html; charset=utf-8")
                self.send_header("Content-Length", str(len(body)))
                for k, v in head.items():
                    self.send_header(k, v)
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *a):
                pass

        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        self.server.daemon_threads = True
        self.port = self.server.server_port
        threading.Thread(target=self.server.serve_forever, daemon=True).start()

    def url(self, path):
        return "http://127.0.0.1:%d%s" % (self.port, path)

    def seen(self, path):
        return [a for a in self.asked if a[0].split("?")[0] == path]


def bundle(name, pages):
    """A new 1080p30 project: `pages` maps an input ID to its address."""
    path = "%s/%s.freemix" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    with open(path + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": 30, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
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

    def __init__(self, path, pages, *words, options="interactive,private"):
        Daemon.count += 1
        self.path, self.http, self.control, self.keys = path, free_port(), free_port(), 0
        env = dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER)
        line = [BIN + "/freemixd", "serve", path, "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                "--native-media", "--browser-helper", BIN + "/freemix-browser"]
        for number, url in pages.items():
            wanted = options(number) if callable(options) else options
            line += ["--allow-network-input", str(number), "--allow-browser", "%d=%s" % (number, url), "--browser-options", "%d=%s" % (number, wanted)]
        self.log = open("%s/daemon%d.log" % (WORK, Daemon.count), "w")
        self.p = subprocess.Popen(line + list(map(str, words)), stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=env)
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


def near(a, b, off=24):
    return a is not None and all(abs(x - y) <= off for x, y in zip(a, b))


def processes():
    """pid -> (parent, CPU seconds, private MiB, shared MiB, command)"""
    out = {}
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
                              (int(pages[1]) - int(pages[2])) / 256, int(pages[2]) / 256, words)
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
        if "--type=" not in row[4] and "/browser-profiles/input-%d " % number in row[4] and "--remote-debugging-pipe" in row[4] and table.get(row[0], (0, 0, 0, 0, ""))[4].count("--freemix-browser-protocol"):
            return row[0], pid, [p for p in below(table, pid) if "--type=renderer" in table[p][4]]
    return None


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
