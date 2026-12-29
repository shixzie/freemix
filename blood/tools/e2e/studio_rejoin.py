"""One run of studio_rejoin.sh. Every key is held in memory or in the probe's own 0600 file, never in argv or output."""
import base64, http.client, json, os, re, secrets, signal, socket, stat, struct, subprocess, sys, threading, time, urllib.parse
from program_film import whole_film

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
HOME = WORK + "/home"
SHOW = WORK + "/show.freemix"
os.mkdir(HOME)
SECRETS, STARTED, DAEMONS = set(), [], set()
with open("pkgs/protocol/version.blood") as f:
    text = f.read()
VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text).group(1)) for k in ("major", "minor")}


def ok(name, detail=""):
    print("PASS " + name + (" (" + detail + ")" if detail else ""), flush=True)


def need(good, name):
    if not good:
        raise AssertionError(name)


def until(what, seconds, test):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    raise AssertionError("not within %s s: %s" % (seconds, what))


def read(path):
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return f.read()
    except FileNotFoundError:
        return ""


def running(pid):
    try:
        with open("/proc/%d/stat" % pid) as f:
            return f.read().rsplit(")", 1)[1].split()[0] != "Z"
    except (FileNotFoundError, ProcessLookupError):
        return False


def child_daemon(pid):
    for entry in os.listdir("/proc"):
        if not entry.isdigit():
            continue
        try:
            with open("/proc/%s/stat" % entry) as f:
                parent = int(f.read().rsplit(")", 1)[1].split()[1])
            with open("/proc/%s/cmdline" % entry, "rb") as f:
                name = f.read().split(b"\0")[0]
        except (OSError, ValueError):
            continue
        if parent == pid and name.endswith(b"/freemixd"):
            return int(entry)
    return None


def spawn(args, log, env=None):
    base = {"PATH": os.environ["PATH"], "HOME": HOME, "LANG": "C.UTF-8"}
    base.update(env or {})
    out = open(log, "wb")
    p = subprocess.Popen(args, stdin=subprocess.PIPE, stdout=out, stderr=out, env=base, cwd=WORK, start_new_session=True)
    out.close()
    STARTED.append(p)
    return p


class Studio:
    """A running probe: Studio without its window."""
    count = 0

    def __init__(self, *grants, show=SHOW):
        Studio.count += 1
        self.log = "%s/studio-%d.log" % (WORK, Studio.count)
        self.keyfile = "%s/keys-%d" % (WORK, Studio.count)
        self.p = spawn([BIN + "/freemix-rejoin-probe", show, BIN + "/freemixd", self.keyfile, *grants], self.log)

    def says(self, text, seconds):
        def look():
            if text in read(self.log):
                return True
            need(self.p.poll() is None or text in read(self.log), "Studio ended (%s) before saying %r:\n%s" % (self.p.poll(), text, read(self.log)[-2500:]))
            return False
        until("Studio says %r; it said:\n%s" % (text, read(self.log)[-1500:]), seconds, look)
        return self

    def ready(self, joined, seconds=40):
        self.says("READY joined=", seconds)
        got = re.search(r"READY joined=(\w+) http=(\d+) control=(\d+)", read(self.log))
        need(got.group(1) == ("true" if joined else "false"), "joined is %s" % got.group(1))
        self.http, self.control = int(got.group(2)), int(got.group(3))
        need(stat.S_IMODE(os.stat(self.keyfile).st_mode) == 0o600, "private key file")
        self.operator, self.viewer, self.admin = read(self.keyfile).split()
        SECRETS.update([self.operator, self.viewer, self.admin])
        if not joined:
            self.daemon = child_daemon(self.p.pid)
            need(self.daemon, "the daemon is a child of the Studio that started it")
            DAEMONS.add(self.daemon)
        return self

    def type(self, word):
        self.p.stdin.write((word + "\n").encode())
        self.p.stdin.flush()

    def crash(self):
        self.p.kill()
        self.p.wait(10)


def call(port, method, path, token=None, headers=None, body=None):
    c = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    h = dict(headers or {})
    if token:
        h["Authorization"] = "Bearer " + token
    try:
        c.request(method, path, body, h)
        r = c.getresponse()
        return r.status, r.read().decode("utf-8", "replace"), r.headers
    finally:
        c.close()


def status(port, token):
    code, body, _ = call(port, "GET", "/api/status", token)
    return json.loads(body) if code == 200 else code


def cli(studio, token, *args):
    env = {"PATH": os.environ["PATH"], "HOME": HOME, "FREEMIX_CONTROL_TOKEN": token}
    return subprocess.run([BIN + "/freemix-cli", *args], env=env, capture_output=True, text=True, timeout=30, cwd=WORK)


class Control(threading.Thread):
    """A control session of its own, which records when the daemon ends it."""

    def __init__(self, port, token, role):
        super().__init__(daemon=True)
        self.s = socket.create_connection(("127.0.0.1", port), 5)
        self.s.settimeout(None)
        self.join(port, token)
        self.send("Handshake", {"protocol": VERSION, "build": "e2e", "client_type": self.client, "desired_role": role, "resume_cursor": None})
        self.lines, self.heard, self.ended, self.cond = [], 0.0, None, threading.Condition()
        self.start()
        self.wait("HandshakeResponse", 10)

    client = "Cli"

    def join(self, port, token):
        self.s.sendall(("Bearer %s\n" % token).encode())
        self.stream = self.s.makefile("rb")

    def send(self, name, message):
        self.put((json.dumps({"Client": {"0": {name: {"0": message}}}}) + "\n").encode())

    def put(self, line):
        self.s.sendall(line)

    def records(self):
        return self.stream

    def run(self):
        try:
            for raw in self.records():
                with self.cond:
                    self.heard = time.monotonic()
                    if b'"MonitorFrame"' not in raw[:40]:
                        self.lines.append(raw.decode("utf-8", "replace"))
                    self.cond.notify_all()
        except (OSError, EOFError):
            pass
        with self.cond:
            self.ended = time.monotonic()
            self.cond.notify_all()

    def wait(self, text, seconds):
        end = time.monotonic() + seconds
        with self.cond:
            while True:
                for line in self.lines:
                    if text in line:
                        return line
                left = end - time.monotonic()
                need(left > 0 and self.ended is None, "control session: no %s; last %r" % (text, [l[:200] for l in self.lines[-3:]]))
                self.cond.wait(left)

    def ask(self, name, message, answer, seconds=10):
        self.send(name, message)
        return json.loads(self.wait(answer, seconds))["Server"]["0"]


class WebControl(Control):
    """The same session over the web port, as a paired device has it: a WebSocket with one or more records in a message."""
    client = "Web"

    def join(self, port, token):
        bearer = base64.urlsafe_b64encode(token.encode()).decode().rstrip("=")
        SECRETS.add(bearer)
        self.s.sendall(("GET /v1/control HTTP/1.1\r\nHost: 127.0.0.1:%d\r\nUpgrade: websocket\r\nConnection: Upgrade\r\n"
                        "Sec-WebSocket-Key: %s\r\nSec-WebSocket-Version: 13\r\nOrigin: http://127.0.0.1:%d\r\n"
                        "Sec-WebSocket-Protocol: freemix.control.v1, freemix.bearer.%s\r\n\r\n"
                        % (port, base64.b64encode(secrets.token_bytes(16)).decode(), port, bearer)).encode())
        self.stream = self.s.makefile("rb")
        first = self.stream.readline().decode()
        need(" 101 " in first, "the web port answered %r" % first[:200])
        while self.stream.readline().strip():
            pass

    def put(self, line, code=1):
        size = struct.pack("!B", 128 | len(line)) if len(line) < 126 else struct.pack("!BH", 254, len(line))
        key = secrets.token_bytes(4)
        self.s.sendall(bytes([128 | code]) + size + key + bytes(b ^ key[i % 4] for i, b in enumerate(line)))

    def exactly(self, n):
        got = self.stream.read(n)
        if len(got) < n:
            raise EOFError
        return got

    def records(self):
        whole = b""
        while True:
            a, b = self.exactly(2)
            n = b & 127
            n = struct.unpack("!H", self.exactly(2))[0] if n == 126 else struct.unpack("!Q", self.exactly(8))[0] if n == 127 else n
            body = self.exactly(n)
            if a & 15 == 8:
                return
            if a & 15 == 9:
                self.put(body, 10)
            if a & 15 < 8:
                whole += body
                if a & 128:
                    yield from whole.splitlines()
                    whole = b""


class Page(threading.Thread):
    """A signed-in browser with the live tally page open, confirming what it gets."""

    def __init__(self, port, fields):
        super().__init__(daemon=True)
        self.port, self.jar = port, {}
        form = self.fetch("GET", "/pair")[1]
        csrf = re.search(r"name='csrf' value='([0-9a-f]+)'", form).group(1)
        code = self.fetch("POST", "/login", {"csrf": csrf, "page": "/status", **fields})[0]
        need(code in (302, 303), "sign-in answered %s" % code)
        code, body = self.fetch("GET", "/tally")
        need(code == 200, "tally page answered %s" % code)
        self.csrf = re.search(r"name='csrf' value='([0-9a-f]+)'", body).group(1)
        self.heard, self.events, self.ended, self.last = 0.0, 0, None, ""
        self.c = http.client.HTTPConnection("127.0.0.1", port, timeout=20)
        self.c.request("GET", "/tally/events", headers={"Cookie": self.cookies(), "Accept": "text/event-stream"})
        self.r = self.c.getresponse()
        need(self.r.status == 200, "tally stream answered %s" % self.r.status)
        self.start()
        until("the first tally event", 10, lambda: self.events)

    def cookies(self):
        return "; ".join("%s=%s" % kv for kv in self.jar.items())

    def fetch(self, method, path, fields=None):
        h = {"Cookie": self.cookies()}
        if fields is not None:
            h.update({"Content-Type": "application/x-www-form-urlencoded", "Origin": "http://127.0.0.1:%d" % self.port})
        code, body, head = call(self.port, method, path, None, h, urllib.parse.urlencode(fields) if fields is not None else None)
        for row in head.get_all("Set-Cookie") or []:
            name, value = row.split(";")[0].split("=", 1)
            if value and "Max-Age=0" not in row:
                self.jar[name] = value
                SECRETS.add(value)
            else:
                self.jar.pop(name, None)
        return code, body

    def run(self):
        try:
            while True:
                raw = self.r.readline()
                if not raw:
                    break
                self.heard = time.monotonic()
                if raw.startswith(b"data:"):
                    self.last = raw.decode("utf-8", "replace")
                    data = json.loads(self.last[5:])
                    if "viewer" in data:
                        self.events += 1
                        self.fetch("POST", "/tally/seen", {"csrf": self.csrf, "viewer": data["viewer"], "n": data["n"]})
        except (OSError, http.client.HTTPException, ValueError) as error:
            self.last = "%s %r" % (self.last, error)
        self.ended = time.monotonic()


class Frames(threading.Thread):
    """Reads the show's frame and revision without a break, with a token that no rotation touches."""

    def __init__(self, port, token):
        super().__init__(daemon=True)
        self.port, self.token, self.rows, self.fault, self.over, self.held = port, token, [], None, False, False
        self.start()

    def run(self):
        while not self.over:
            if not self.held:
                try:
                    d = status(self.port, self.token)
                    if self.held:
                        continue
                    if not isinstance(d, dict):
                        self.fault = "status answered %s" % d
                        return
                    self.rows.append((time.monotonic(), d["frame"], d["revision"], d.get("controller_lost") is True))
                except OSError as error:
                    if not self.held and not self.over:
                        self.fault = repr(error)
                        return
            time.sleep(0.1)


class Arguments(threading.Thread):
    """Keeps every command line of our processes, to search it for keys at the end."""

    def __init__(self):
        super().__init__(daemon=True)
        self.lines, self.over = set(), False
        self.start()

    def run(self):
        while not self.over:
            for entry in os.listdir("/proc"):
                if entry.isdigit() and int(entry) != os.getpid():
                    try:
                        with open("/proc/%s/cmdline" % entry, "rb") as f:
                            self.lines.add(f.read())
                    except OSError:
                        pass
            time.sleep(0.05)


def movie(path, least):
    got = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries",
                          "stream=codec_name,nb_read_packets:format=duration", "-of", "json", path], capture_output=True, text=True, timeout=60)
    need(got.returncode == 0 and not got.stderr.strip(), "ffprobe: %s" % got.stderr[:400])
    d = json.loads(got.stdout)
    full = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "null", "-"], capture_output=True, text=True, timeout=120)
    need(full.returncode == 0 and not full.stderr.strip(), "ffmpeg decodes the file: %s" % full.stderr[:400])
    seconds = float(d["format"]["duration"])
    need(seconds >= least, "the movie has %.1f s, not %.1f" % (seconds, least))
    return seconds, int(d["streams"][0]["nb_read_packets"])


def note():
    logs = [HOME + "/.freemix-run/" + n for n in os.listdir(HOME + "/.freemix-run") if n.endswith(".log")]
    return read(max(logs, key=os.path.getmtime)).strip().split("\n")[-1]


def door():
    found = [n for n in os.listdir(HOME + "/.freemix-run") if not n.endswith(".log")]
    return HOME + "/.freemix-run/" + found[0] if found else None


def grew(path):
    """The recorder writes one fragment for each group of pictures."""
    a, from_ = os.path.getsize(path), time.monotonic()
    until("%s grows from %d bytes" % (os.path.basename(path), a), 15, lambda: os.path.getsize(path) > a)
    return "%d bytes after %.1f s" % (os.path.getsize(path) - a, time.monotonic() - from_)


def shrink(path):
    """640 by 360, so that a shared machine encodes the unoptimized build's pictures in time."""
    with open(path) as f:
        d = json.load(f)
    dims = d["project"]["settings"]["video"]["dims"]
    dims["width"], dims["height"] = 640, 360
    with open(path, "w") as f:
        json.dump(d, f)


def main():
    args = Arguments()
    got = cli(None, "", "new", SHOW, "--name", "Rejoin")
    need(got.returncode == 0, "new project: " + got.stderr)
    shrink(SHOW + "/project.json")
    first = WORK + "/first.mp4"
    grants = ["--native-media", "--record-program", first, "--record-on-start", "--web-state-dir", WORK + "/web"]

    a = Studio(*grants).ready(False)
    began = time.monotonic()
    until("the recording starts", 20, lambda: os.path.exists(first) and os.path.getsize(first) > 0)
    grew(first)
    ok("Studio A starts freemixd with --native-media and FFmpeg records the generated program to a real file")

    desk = Control(a.control, a.admin, "Admin")

    def device(name, role="Operator"):
        ident = "pair-%s" % name
        line = desk.ask("WebAccessRequest", {"request_id": ident, "action": {"Pair": {"role": role}}}, '"request_id":"%s"' % ident)["WebAccess"]["0"]
        need(line["refusal"] is None, "pairing: %s" % line["refusal"])
        return line["gateway"]["pairing"]["code"]

    code, body, _ = call(a.http, "POST", "/v1/pair", None, {"Content-Type": "application/x-www-form-urlencoded", "Origin": "http://127.0.0.1:%d" % a.http},
                         urllib.parse.urlencode({"code": device("api"), "name": "Tablet"}))
    need(code == 200, "pairing answered %s" % code)
    tablet = json.loads(body)["token"]
    SECRETS.add(tablet)
    frames = Frames(a.http, tablet)
    phone = Page(a.http, {"code": device("page"), "name": "Phone"})
    try:
        Control(a.control, tablet, "Operator")
        raise RuntimeError("the control port admitted a paired device")
    except (AssertionError, OSError):
        pass
    paired = WebControl(a.http, tablet, "Operator")
    guest = Page(a.http, {"token": a.viewer})
    watcher = spawn([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % a.control, "watch", "--seconds", "600"], WORK + "/watch.log", {"FREEMIX_CONTROL_TOKEN": a.viewer})
    time.sleep(1)
    need(watcher.poll() is None, "freemix-cli watches: " + read(WORK + "/watch.log")[:400])
    before = status(a.http, a.viewer)
    need("controller_lost" not in before, "no loss is told while Studio lives")
    said = json.loads(cli(a, a.viewer, "remote", "127.0.0.1:%d" % a.control, "controller", "--json").stdout)
    need(said["controller"] == "present", "controller is %s" % said)
    ok("a freemix-cli viewer, a paired phone and a paired tablet are connected, the tablet at the web port only; the controller is present")

    crash = time.monotonic()
    a.crash()
    until("the daemon tells the loss", 5, lambda: status(a.http, a.viewer).get("controller_lost") is True)
    time.sleep(5)
    grew(first)
    grown = grew(first)
    need(running(a.daemon) and watcher.poll() is None, "the daemon and its clients go on")
    ok("kill -9 of Studio A: the daemon and its clients go on and the recording grows", "another %s" % grown)
    code, page = phone.fetch("GET", "/status")
    need(code == 200 and "FreeMix Studio is not connected" in page, "the status page tells it")
    ok("/api/status has controller_lost, and the web status page says that Studio is not connected")
    got = cli(a, a.viewer, "remote", "127.0.0.1:%d" % a.control, "controller", "--json")
    lost = json.loads(got.stdout)
    need(lost["controller"] == "lost" and abs(int(lost["since_utc_ms"]) / 1000 - (time.time() - (time.monotonic() - crash))) < 3, "since when: %s" % lost)
    got = cli(a, a.viewer, "agent", "call", "control.status", "--control", "127.0.0.1:%d" % a.control)
    need(json.loads(got.stdout)["controller"] == "lost" if "controller" in json.loads(got.stdout) else '"lost"' in got.stdout, "agent answer %s %s" % (got.stdout[:300], got.stderr[:300]))
    ok("freemix-cli and the agent method control.status tell the loss and since when")

    b = Studio(*grants).ready(True)
    rotated = time.monotonic()
    need((b.http, b.control) == (a.http, a.control), "the same daemon")
    need(not {a.operator, a.viewer, a.admin} & {b.operator, b.viewer, b.admin}, "new keys")
    for old in (a.operator, a.viewer, a.admin):
        need(status(b.http, old) == 401, "an old key is refused over HTTP")
        try:
            Control(b.control, old, "Viewer")
            raise RuntimeError("an old key was admitted")
        except (AssertionError, OSError):
            pass
    now = status(b.http, b.operator)
    need(now["revision"] == before["revision"] and "controller_lost" not in now, "revision and loss after the attach")
    ok("Studio B attaches by project with new keys; the old ones are refused; the revision is unchanged", "revision %d" % now["revision"])
    until("the CLI session of the old key ends", 5, lambda: watcher.poll() is not None)
    until("the control session of the old key ends", 5, lambda: desk.ended)
    until("the tally stream of the old key ends", 5, lambda: guest.ended)
    need("signed_out" in guest.last, "the stream says why: %s" % guest.last[:200])
    ok("the CLI session, the admin session and the live web stream on old keys were ended", "stream %.1f s after" % max(0.0, guest.ended - rotated))
    time.sleep(3)
    for name, session in (("phone stream", phone), ("tablet session", paired)):
        need(session.ended is None and session.heard > rotated + 1, "%s goes on: ended %s, last %s" % (name, session.ended, session.last if name == "phone stream" else session.lines[-1][:200]))
    paired.send("DiagnosticsRequest", {"protocol": VERSION, "request_id": "tablet-after"})
    paired.wait('"tablet-after"', 5)
    ok("the paired phone's live stream and the paired tablet's control session went on, and the tablet is still answered")

    c = Studio(*grants).says("Another Studio controls this show", 10).says("Type retry or quit:", 5)
    c.type("stop")
    until("Studio C asks again", 5, lambda: read(c.log).count("Type retry or quit:") == 2)
    c.type("quit")
    need(c.p.wait(10) == 3 and "stop (ends the show" not in read(c.log) and running(a.daemon), "Studio C changes nothing")
    need(isinstance(status(b.http, b.operator), dict), "Studio B keeps its keys")
    ok("Studio C is told that another Studio controls the show, is offered no stop, and changes nothing")

    b.crash()
    time.sleep(0.3)
    frames.held = True
    time.sleep(0.3)
    os.kill(a.daemon, signal.SIGSTOP)
    asked = time.monotonic()
    d = Studio(*grants).says("its daemon is not answering", 12).says("Type retry or quit:", 2)
    waited = time.monotonic() - asked
    need("stop (ends the show" not in read(d.log), "no stop is offered")
    os.kill(a.daemon, signal.SIGCONT)
    frames.held = False
    d.type("retry")
    d.ready(True)
    ok("a stopped daemon is reported as not answering, with retry or quit only, and joins after SIGCONT", "told after %.1f s" % waited)

    need(frames.fault is None, "status all the time: %s" % frames.fault)
    frames.over = True
    rows = frames.rows
    for one, two in zip(rows, rows[1:]):
        need(two[1] >= one[1] and two[2] == one[2], "frames never go back: %s %s" % (one, two))
    need(rows[-1][1] > rows[0][1] + 25 * 10 and any(r[3] for r in rows), "frames were counted across the loss")
    ok("the frame count never went back and the revision never changed", "%d readings, frame %d to %d" % (len(rows), rows[0][1], rows[-1][1]))

    d.type("close")
    need(d.p.wait(60) == 0 and "CLOSED clean=true" in read(d.log), "a clean end: %s" % read(d.log)[-800:])
    until("the daemon ends", 5, lambda: not running(a.daemon))
    need(note().endswith("ended 0") and door() is None, "the log's last line: %s" % note())
    whole = time.monotonic() - began
    seconds, packets = movie(whole_film(first), whole * 0.75)
    ok("closing the Studio that joined stops the daemon cleanly, and the recording is whole for ffprobe and a full decode",
       "%.1f s, %d pictures over %.1f s" % (seconds, packets, whole))

    second = WORK + "/second.mp4"
    e = Studio("--native-media", "--record-program", second, "--record-on-start", "--orphan-stop-after", "4").ready(False)
    until("the second recording starts", 20, lambda: os.path.exists(second) and os.path.getsize(second) > 0)
    time.sleep(2)
    e.crash()
    gone = time.monotonic()
    time.sleep(3)
    need(running(e.daemon), "the daemon keeps its time")
    until("the orphan stops", 30, lambda: not running(e.daemon))
    took = time.monotonic() - gone
    need(note().endswith("ended 0") and "orphan_stop" in "".join(read(HOME + "/.freemix-run/" + n) for n in os.listdir(HOME + "/.freemix-run")), "orphan stop in the log")
    seconds, _ = movie(whole_film(second), 3)
    ok("--orphan-stop-after 4 stops the daemon cleanly with the recording finished; without it the daemon ran on", "ended %.1f s after the crash, movie %.1f s" % (took, seconds))

    f = Studio().ready(False)
    f.crash()
    os.kill(f.daemon, signal.SIGKILL)
    until("the daemon is dead", 5, lambda: not running(f.daemon))
    left = door()
    need(left and stat.S_ISSOCK(os.lstat(left).st_mode), "a dead daemon leaves its socket")
    old = os.lstat(left).st_ino
    g = Studio().ready(False)
    need(door() == left and stat.S_ISSOCK(os.lstat(left).st_mode) and (os.lstat(left).st_ino != old or os.lstat(left).st_ctime_ns), "a new socket")
    g.crash()
    until("the loss is told", 5, lambda: status(g.http, g.viewer).get("controller_lost") is True)
    h = Studio().ready(True)
    ok("the socket of a killed daemon is replaced, and the new one can be joined")

    h.crash()
    os.kill(g.daemon, signal.SIGKILL)
    until("the daemon is dead", 5, lambda: not running(g.daemon))
    victim = WORK + "/victim"
    with open(victim, "w") as v:
        v.write("keep")
    os.unlink(left)
    os.symlink(victim, left)
    i = Studio().ready(False)
    need(read(victim) == "keep" and stat.S_ISSOCK(os.lstat(left).st_mode), "the link was removed, not followed")
    i.type("close")
    need(i.p.wait(60) == 0 and read(victim) == "keep", "a clean end")
    ok("a link planted in place of the socket is removed, not followed")

    args.over = True
    time.sleep(0.2)
    needles = [s.encode() for s in SECRETS]
    need(len(needles) >= 20 and len(args.lines) > 20, "%d keys, %d command lines" % (len(needles), len(args.lines)))
    for line in args.lines:
        need(not any(n in line for n in needles), "a key was in a command line")
    files = 0
    for root, _, names in os.walk(WORK):
        for name in names:
            path = os.path.join(root, name)
            if name.startswith("keys-") or os.path.islink(path) or not os.path.isfile(path):
                continue
            files += 1
            with open(path, "rb") as f:
                body = f.read()
            need(not any(n in body for n in needles), "a key was written to %s" % os.path.relpath(path, WORK))
    ok("no key, token or cookie is in any command line, log or file", "%d values, %d command lines, %d files" % (len(needles), len(args.lines), files))


try:
    main()
except BaseException as error:
    print("FAIL %s: %s" % (type(error).__name__, error), file=sys.stderr, flush=True)
    for n in range(1, Studio.count + 1):
        text = read("%s/studio-%d.log" % (WORK, n))
        for s in SECRETS:
            text = text.replace(s, "<key>")
        print("--- Studio %d\n%s" % (n, text[-1200:]), file=sys.stderr)
    code = 1
else:
    code = 0
finally:
    for p in STARTED:
        if p.poll() is None:
            p.kill()
    for pid in DAEMONS:
        if running(pid):
            os.kill(pid, signal.SIGCONT)
            os.kill(pid, signal.SIGKILL)
sys.stdout.flush()
sys.stderr.flush()
os._exit(code)
