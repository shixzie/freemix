"""What the OMT daemon scripts share: a daemon, reference peers and checks.
Runs inside the network namespace of omt_lib.sh. Tokens stay in the environment."""
import json, os, re, secrets, signal, socket, subprocess, sys, time, urllib.error, urllib.request

BIN, WORK, REF = os.environ["FM_BIN"], os.environ["FM_WORK"], os.environ["REF"]
DAEMON = os.environ.get("OMT_FREEMIXD", BIN + "/freemixd")
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
RUNNING, FAILED = [], []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail) if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return bool(good)


def until(test, seconds=15):
    end = time.time() + seconds
    while time.time() < end:
        got = test()
        if got:
            return got
        time.sleep(0.1)
    return test()


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


class Process:
    def __init__(self, name, command, env=None):
        self.path = "%s/%s.log" % (WORK, name)
        self.log = open(self.path, "w")
        self.p = subprocess.Popen(command, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=env)
        RUNNING.append(self)

    def text(self):
        with open(self.path, errors="replace") as f:
            return f.read()

    def last(self, word):
        lines = [l for l in self.text().splitlines() if l.startswith(word)]
        return lines[-1] if lines else ""

    def alive(self):
        return self.p.poll() is None

    def stop(self, sig=signal.SIGKILL, seconds=30):
        """Exit code, or None when it had to be killed."""
        if self.alive():
            self.p.send_signal(sig)
        try:
            code = self.p.wait(seconds)
        except subprocess.TimeoutExpired:
            self.p.kill()
            self.p.wait()
            code = None
        self.log.close()
        if self in RUNNING:
            RUNNING.remove(self)
        return code


class Peer(Process):
    """play or watch of tools/e2e/omt_reference/Timed.cs"""
    count = 0

    def __init__(self, *words):
        Peer.count += 1
        super().__init__("peer%d-%s" % (Peer.count, words[0]), [os.environ["DOTNET_ROOT"] + "/dotnet", REF + "/bin/omt_reference.dll", *map(str, words)])

    def port(self):
        line = until(lambda: self.last("ready port="), 20)
        return int(line.split("=")[1].split()[0]) if line else 0

    def name(self):
        """What it is called on the discovery server."""
        self.port()
        return self.last("ready port=").split("name=")[1]

    def report(self, seconds=60):
        """The fields of its last line, once it has ended."""
        try:
            self.p.wait(seconds)
        except subprocess.TimeoutExpired:
            pass
        self.stop()
        line = self.last("watched") or self.last("played")
        out = {k: v for k, v in re.findall(r"(\w+)=(\S+)", line)}
        out["codec"] = out.get("codec", "")
        return out if line else {"shape": "nothing: " + self.text()[-300:]}


def network(port=6400):
    """An OMT grant replaces this address, and projects cannot hold omt:// ones."""
    return {"NetworkStream": {"config": {
        "url": "tcp://127.0.0.1:%d" % port, "transport": "Auto", "mode": "Caller", "jitter_ms": 0, "reconnect_attempts": 0, "reconnect_delay_ms": 100,
        "timeout_ms": 0, "stream_id": None, "stream_key": None, "passphrase": None, "loss_slate": True}}}


def bundle(name, width, height, num, den, kinds, program=1, preview=2, change=None):
    """A new project whose inputs `kinds` replaces by ID."""
    path = "%s/%s.freemix" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    with open(path + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": num, "den": den}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": width, "height": height}, rate=rate)
    for row in p["inputs"]:
        if row["id"]["value"] in kinds:
            row["kind"] = kinds[row["id"]["value"]]
    p["main_mix"] = {"desired_program": {"value": program}, "desired_preview": {"value": preview}}
    if change:
        change(p)
    with open(path + "/project.json", "w") as f:
        json.dump(whole, f)
    return path


class Daemon(Process):
    count = 0

    def __init__(self, path, *words):
        Daemon.count += 1
        self.http = free_port()
        self.keys = 0
        env = dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER)
        env.pop("LD_LIBRARY_PATH", None)
        super().__init__("daemon%d" % Daemon.count, [DAEMON, "serve", path, "--port", str(self.http), "--native-media", *map(str, words)], env)
        ready = until(lambda: not self.alive() or self.ask("/api/status"), 60)
        if not ready or not self.alive():
            print(self.text()[-3000:])
            check("the daemon starts", False)
            finish()

    def ask(self, path, body=None):
        q = urllib.request.Request("http://127.0.0.1:%d%s" % (self.http, path), headers={"Authorization": "Bearer " + OPERATOR})
        if body is not None:
            q.data = json.dumps(body).encode()
            q.add_header("Content-Type", "application/json")
        try:
            with urllib.request.urlopen(q, timeout=10) as r:
                return json.loads(r.read() or b"{}")
        except urllib.error.HTTPError as e:
            print("  %s: %d %s" % (path, e.code, e.read()[:200]))
        except (OSError, ValueError):
            pass
        return None

    def do(self, path, **body):
        self.keys += 1
        return self.ask(path, dict(body, idempotency_key="omt-%d" % self.keys))

    def media(self):
        return self.ask("/api/media/status") or {}

    def input(self, number):
        for row in (self.media().get("omt") or {}).get("inputs", []):
            if row["input"] == number:
                return row
        return {}

    def output(self, source):
        for row in (self.media().get("omt") or {}).get("outputs", []):
            if row["source"] == source:
                return row
        return {}

    def cut(self, number):
        self.do("/api/switch/preview", input=number)
        self.do("/api/switch/cut")

    def end(self, name):
        begin = time.time()
        code = self.stop(signal.SIGTERM, 30)
        check(name + ": SIGTERM ends the daemon", code == 0, "exit %s in %.1f s" % (code, time.time() - begin))
        if code != 0:
            print(self.text()[-1500:])

    def usage(self):
        """(CPU seconds so far, resident MiB, threads, open files) of the daemon alone"""
        with open("/proc/%d/stat" % self.p.pid) as f:
            row = f.read().rsplit(") ", 1)[1].split()
        with open("/proc/%d/status" % self.p.pid) as f:
            text = f.read()
        files = len(os.listdir("/proc/%d/fd" % self.p.pid))
        return (int(row[11]) + int(row[12])) / os.sysconf("SC_CLK_TCK"), int(re.search(r"VmRSS:\s+(\d+)", text)[1]) / 1024, int(row[17]), files


def number(report, key):
    try:
        return float(report.get(key, "nan"))
    except ValueError:
        return float("nan")


def triple(report, key):
    """min/median/max, or age's median/99th/max"""
    parts = report.get(key, "").split("/")
    return [float(x) for x in parts] if len(parts) == 3 else [float("nan")] * 3


def brief(report):
    return " ".join("%s=%s" % (k, report[k]) for k in ("pictures", "shape", "codec", "flags", "missed", "repeats", "worst", "longest", "age", "sync", "beats",
                                                       "levels", "rate", "channels", "tones", "dropped") if report.get(k, "") != "")


def finish():
    for one in list(RUNNING):
        one.stop()
    if FAILED:
        print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)))
        sys.exit(1)
    print("PASS all")
    sys.exit(0)
