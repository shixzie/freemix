"""The runs behind vmix_daemon.sh. Usage: vmix_daemon.py COMPANION_DIST RUNS. An empty COMPANION_DIST leaves Companion out."""
import collections, glob, json, os, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.request
import xml.etree.ElementTree as ET
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import vmix_client as vmix
from vmix_client import Line, check, show

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
DIST, RUNS = sys.argv[1], int(sys.argv[2])
CUTS, PLACES, TITLE = 240, 32, 5
# The unoptimised build of the sandbox cannot record 1080p in real time, with or without vMix clients.
WIDTH, HEIGHT = 1280, 720
OPERATOR, VIEWER, ADMIN = (secrets.token_hex(32) for _ in range(3))
DONE = b"FUNCTION OK Completed\r\n"
FORBIDDEN = b"FUNCTION ER forbidden: caller role is not authorized for this command\r\n"
RUNNING = []


def passed(text):
    print("PASS " + text, flush=True)


def until(what, test, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    check(False, what)


def ports(count):
    held = [socket.socket() for _ in range(count)]
    for one in held:
        one.bind(("127.0.0.1", 0))
    out = [one.getsockname()[1] for one in held]
    for one in held:
        one.close()
    return out


def processes():
    """pid -> (parent, session, state, command line)"""
    out = {}
    for path in glob.glob("/proc/[0-9]*"):
        try:
            with open(path + "/stat") as f:
                rest = f.read().rpartition(")")[2].split()
            with open(path + "/cmdline", "rb") as f:
                words = f.read()
        except OSError:
            continue
        out[int(path[6:])] = (int(rest[1]), int(rest[3]), rest[0], words)
    return out


def below(root):
    table, found, look = processes(), set(), [root]
    while look:
        at = look.pop()
        for pid, row in table.items():
            if row[0] == at and pid not in found:
                found.add(pid)
                look.append(pid)
    return found


class Daemon:
    def __init__(self, name, native=True):
        self.dir = f"{WORK}/{name}"
        os.makedirs(self.dir + "/rec")
        os.makedirs(self.dir + "/home")
        os.makedirs(self.dir + "/files")
        self.native, self.log, self.p, self.starts = native, self.dir + "/log", None, 0
        self.http, self.control, self.tcp, self.web, self.status = ports(5)
        vmix.HTTP, vmix.TCP = self.web, self.tcp
        subprocess.run([BIN + "/freemixd", "serve", self.dir + "/show.freemix", "--port", str(self.http), "--once"], check=True, timeout=30, stdin=subprocess.DEVNULL,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, env=dict(os.environ, HOME=self.dir + "/home"))
        path = self.dir + "/show.freemix/project.json"
        with open(path) as f:
            show = json.load(f)
        show["project"]["settings"]["video"]["dims"] = {"width": WIDTH, "height": HEIGHT}
        with open(path, "w") as f:
            json.dump(show, f)

    def start(self, *more):
        # The daemon never writes over a recording.
        self.starts += 1
        media = ["--native-media", "--record-program", f"{self.dir}/rec/show{self.starts}.mp4"] if self.native else ["--sim"]
        env = dict(os.environ, HOME=self.dir + "/home", FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN)
        at = lambda port: f"127.0.0.1:{port}"
        self.said = os.path.getsize(self.log) if os.path.exists(self.log) else 0
        begun = time.monotonic()
        with open(self.log, "a") as log:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", self.dir + "/show.freemix", "--port", str(self.http), "--control-listen", at(self.control),
                                       "--vmix-listen", at(self.tcp), "--vmix-http-listen", at(self.web), "--status-listen", at(self.status), "--vmix-files", self.dir + "/files", *media, *more],
                                      stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, start_new_session=True)
        RUNNING.append(self.p)
        while self.health() is None:
            check(self.p.poll() is None and time.monotonic() - begun < 60, "the daemon starts", self.text()[-2000:])
            time.sleep(0.02)
        return time.monotonic() - begun

    def text(self):
        with open(self.log, errors="replace") as f:
            f.seek(self.said)
            return f.read()

    def health(self):
        try:
            with urllib.request.urlopen(f"http://127.0.0.1:{self.status}/ready", timeout=2) as reply:
                return json.load(reply)
        except OSError:
            return None

    def stop(self):
        """SIGTERM must end it, and all that it started, with exit 0."""
        mine = below(self.p.pid)
        begun = time.monotonic()
        self.p.send_signal(signal.SIGTERM)
        try:
            code = self.p.wait(40)
        except subprocess.TimeoutExpired:
            code = "none in 40 s"
        took = time.monotonic() - begun
        check(code == 0, "SIGTERM ends the daemon with exit 0", code, self.text()[-1500:])
        check("graceful shutdown complete" in self.text(), "a graceful end", self.text()[-1500:])

        def left():
            table = processes()
            return [pid for pid, row in table.items() if row[2] != "Z" and (pid in mine or row[1] == self.p.pid or self.dir.encode() + b"/" in row[3])]
        end = time.monotonic() + 2
        while left() and time.monotonic() < end:
            time.sleep(0.05)
        check(not left(), "no process is left over", left())
        return took, len(mine)

    def agent(self, method, values, *more):
        done = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", f"127.0.0.1:{self.control}", *more],
                              stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30,
                              env=dict(os.environ, HOME=self.dir + "/home", FREEMIX_CONTROL_TOKEN=ADMIN))
        check(done.returncode == 0, "freemix-cli agent " + method, done.stdout[-500:], done.stderr[-500:])
        return json.loads(done.stdout)

    def add_title(self):
        now = self.agent("show.get", {})
        self.agent("designs.create", {"title": str(TITLE), "name": "Lower third", "preset": "lower_third", "width": WIDTH, "height": HEIGHT, "project": now["project"],
                                      "log": now["log"], "revision": now["revision"], "retryKey": "vmix-title"}, "--project", now["project"], "--grant", "edit")
        until("the title in the document", lambda: vmix.state(OPERATOR).find(f"inputs/input[@number='{TITLE}']/text") is not None)

    def recorders(self):
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/media/status", headers={"Authorization": "Bearer " + OPERATOR})
        with urllib.request.urlopen(ask, timeout=5) as reply:
            return json.load(reply)["destinations"]

    def journal(self):
        with open(self.dir + "/show.freemix/journal/journal.log", errors="replace") as f:
            return f.read()


def companion(tcp, *mode):
    log = open(f"{WORK}/companion.log", "w+")
    p = subprocess.Popen(["node", "tools/e2e/vmix_companion.mjs", DIST, str(tcp), *mode], stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    RUNNING.append(p)
    return p, log


def heard(log):
    with open(log.name, errors="replace") as f:
        return f.read()


def companion_done(p, log, seconds):
    try:
        code = p.wait(seconds)
    except subprocess.TimeoutExpired:
        code = "none"
    text = heard(log)
    if code != 0:
        print(text[:200] + " ... " + text[-3500:], flush=True)
    check(code == 0, "the Companion module", code)
    for line in text.splitlines():
        if re.match("PASS|LATENCY", line):
            print(line, flush=True)


def tokens(daemon):
    for token in (None, "wrong", ADMIN):
        check(vmix.http("", token)[0] == 401 and vmix.call("Cut", token)[0] == 401, "vMix HTTP without an operator's or viewer's token")
    check(vmix.http("", VIEWER)[0] == 200, "a viewer reads")
    refused = (500, b"Error: forbidden: caller role is not authorized for this command")
    for function in ("Cut", "PreviewInput", "StartRecording", "SetText"):
        got = vmix.call(function, VIEWER, Input="2", Value="x")
        check(got == refused, f"{function} for a viewer", got)
    before = vmix.state(VIEWER).findtext("active")
    check(vmix.call("Cut", OPERATOR) == (200, b"OK"), "a cut for an operator")
    check(vmix.state(VIEWER).findtext("active") != before, "the cut")
    check(vmix.call("Cut", OPERATOR) == (200, b"OK"), "a cut for an operator")
    got = vmix.call("SetText", OPERATOR, Input=str(TITLE), Value="x")
    check(got == refused, "SetText for an operator over HTTP", got)
    passed("tokens: vMix HTTP answers 401 without one and to Admin, a viewer reads and is refused functions, an operator cuts but may not SetText")


def told(root):
    """What the document says of the show, without clocks and levels."""
    return [(node.tag, sorted((k, v) for k, v in node.attrib.items() if k not in ("position", "state") and not k.startswith("meter")),
             "" if node.tag == "recording" else (node.text or "").strip()) for node in root.iter()]


def document():
    line = Line()
    line.say("XML")
    size = int(re.fullmatch(rb"XML (\d+)\r\n", line.line())[1])
    body = ET.fromstring(line.take(size))
    check(told(body) == told(vmix.state(OPERATOR)), "one state over both", told(body), told(vmix.state(OPERATOR)))
    check(len(body.findall("inputs/input")) == 5 and (body.findtext("active"), body.findtext("preview")) == ("1", "2"), "the show of the daemon")
    line.silent()
    line.sock.close()
    passed(f"state document: {size} bytes over TCP, the same show as over HTTP, 5 inputs")


def ungranted(daemon):
    check(daemon.health() == {"health": "Healthy", "readiness": "Ready", "vmix_tcp_role": "operator"}, "the role in the status", daemon.health())
    check(f"vMix TCP 127.0.0.1:{daemon.tcp} trusts all local processes as operators" in daemon.text(), "the role on stderr")
    line = Line()
    before = [node.text for node in vmix.state(OPERATOR).iter("text")]
    line.ask(f"FUNCTION SetText Input={TITLE}&Value=Zoe", FORBIDDEN)
    check([node.text for node in vmix.state(OPERATOR).iter("text")] == before, "the title is as before")
    line.sock.close()
    passed("default role: SetText over TCP is refused with the exact reply, the status and stderr say operator")


def recorded(daemon):
    """The most subscribers there may be, one of which cuts, while Program is recorded."""
    time.sleep(0.2)
    lines = [Line() for _ in range(PLACES)]
    # Only a subscriber keeps its place when another client waits for one.
    for line in lines:
        line.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\nTALLY OK 12000\r\n")
    extra = Line(greet=False)
    extra.silent()
    lines[0].ask("SUBSCRIBE ACTS", b"SUBSCRIBE OK ACTS Subscribed\r\n")
    begun, others = time.monotonic(), below(daemon.p.pid)
    lines[0].told("FUNCTION StartRecording", b"ACTS OK Recording 1\r\n", 10)
    until("an encoder", lambda: below(daemon.p.pid) - others)
    lines[0].ask("UNSUBSCRIBE ACTS", b"UNSUBSCRIBE OK ACTS Unsubscribed\r\n")
    first, last = vmix.follow(lines[0], lines, CUTS, b"TALLY OK 12000\r\n", b"TALLY OK 21000\r\n")
    check(vmix.state(OPERATOR).findtext("recording") == "True", "still recording", daemon.recorders(), daemon.text()[-500:])
    path, written = daemon.dir + "/files/recording-log.txt", lambda: open(path, encoding="utf-8").read().splitlines() if os.path.exists(path) else []
    for place, tag in enumerate(("&Value=First half", "&Value=Zweite Hälfte", "")):
        marked = time.monotonic() - begun
        lines[0].ask("FUNCTION WriteDurationToRecordingLog" + (" " + tag[1:] if tag else ""), DONE)
        until("a line in the log", lambda: len(written()) == place + 1)
    log = [line.split("\t") for line in written()]
    h, m, s = map(int, log[-1][1].split(":"))
    check([row[2] for row in log] == ["First half", "Zweite Hälfte", ""] and abs(h * 3600 + m * 60 + s - marked) < 2.5 and all(row[0].endswith("Z") for row in log),
          "the recording log", log, marked)
    lines[0].ask("FUNCTION StopRecording", DONE)
    seconds = time.monotonic() - begun
    # The file can be read while it still grows, and is short then.
    # The guard of a child that has ended is dead too (state Z) and is collected when the daemon starts its next one.
    until("the end of the encoder", lambda: not {p for p in below(daemon.p.pid) - others if processes().get(p, "??Z")[2] != "Z"}, 30)

    films = glob.glob(daemon.dir + "/rec/*.mp4")
    check(films, "a recording in the folder", os.listdir(daemon.dir))

    def whole():
        done = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", "stream=nb_read_packets,duration", "-of", "json",
                               whole_film(films[0])], capture_output=True, text=True)
        return done.returncode == 0 and not done.stderr.strip() and json.loads(done.stdout)["streams"][0]
    movie = until("a whole recording", whole, 30)
    check(abs(float(movie["duration"]) - seconds) < 1.5, "the length of the recording", movie, seconds)
    lines[0].sock.close()
    extra.ask("TALLY", vmix.HELLO + b"TALLY OK 12000\r\n")
    for line in [extra, *lines]:
        line.sock.close()
    passed(f"subscribers: {CUTS} cuts by one of {PLACES} subscribers, each got every change once, client 33 waited without a word and was served once one had left")
    passed(f"recording log: three lines with the time, how long it has recorded ({log[-1][1]}) and the text")
    passed(f"recording: started and stopped over vMix TCP around all cuts, {movie['nb_read_packets']} frames in {float(movie['duration']):.1f} s of {WIDTH}x{HEIGHT} H.264 from --native-media")
    print(f"LATENCY cut to tally while recording, the client that cuts: {show(first)}; until all {PLACES} had it: {show(last)}", flush=True)


class Follower(threading.Thread):
    """As a controller does: subscribed, and back by itself once the server is."""

    def __init__(self, before):
        super().__init__(daemon=True)
        self.line, self.before, self.tally, self.why = Line(), before, None, ""
        self.line.ask("SUBSCRIBE TALLY", b"SUBSCRIBE OK TALLY Subscribed\r\n" + before)
        self.line.sock.settimeout(60)

    def run(self):
        try:
            try:
                more = self.line.sock.recv(100)
                if more:
                    self.why = f"got {more} instead of the end"
                    return
            except ConnectionResetError:
                pass
            self.line.sock.close()
            while True:
                try:
                    self.line = Line()
                    break
                except (ConnectionRefusedError, ConnectionResetError):
                    time.sleep(0.05)
            self.line.say("SUBSCRIBE TALLY")
            if self.line.line() == b"SUBSCRIBE OK TALLY Subscribed\r\n":
                self.tally, self.at = self.line.line(), time.monotonic()
        except (OSError, SystemExit) as why:
            self.why = repr(why)


def restarted(daemon):
    """Companion has three connections but dials five when it returns, so with these
    followers it comes back to a listener that is full, and has to wait for its own places."""
    line = Line()
    line.ask("FUNCTION PreviewInput Input=3", DONE)
    line.ask("FUNCTION Cut", DONE)
    line.ask("FUNCTION PreviewInput Input=4", DONE)
    line.ask("TALLY", b"TALLY OK 00120\r\n")
    line.sock.close()
    time.sleep(0.1)
    if DIST:
        app, log = companion(daemon.tcp, "follow", "3", "4")
        until("Companion before the restart", lambda: "READY" in heard(log))
    crowd = [Follower(b"TALLY OK 00120\r\n") for _ in range(PLACES - 3)]
    for one in crowd:
        one.start()
    revision = re.compile(r"graceful shutdown complete at revision (\d+)")
    took, _ = daemon.stop()
    saved = revision.search(daemon.text())[1]
    ready = daemon.start()
    up = time.monotonic()
    for one in crowd:
        one.join(30)
    states = collections.Counter((one.tally, one.why) for one in crowd)
    check(states == {(b"TALLY OK 00120\r\n", ""): len(crowd)}, "every client is back with the saved state", states)
    if DIST:
        companion_done(app, log, 60)
    else:
        line = Line()
        line.ask("FUNCTION CutDirect Input=1", DONE)
        line.sock.close()
    # This direct cut to input 1, which leaves Preview alone, reaches the new subscriptions as well.
    after = collections.Counter(one.line.until(b"TALLY OK 10020\r\n")[-1] for one in crowd)
    root = vmix.state(OPERATOR)
    check(sum(after.values()) == len(crowd) and root.findtext("active") == "1", "the direct cut after the restart", root.findtext("active"))
    for one in crowd:
        one.line.sock.close()
    passed(f"restart: exit 0 after {took:.2f} s at revision {saved}, on the same ports again {ready:.2f} s after its start; {len(crowd)} clients saw the close, "
           f"came back and were told Program 3 and Preview 4, the last {max(one.at for one in crowd) - up:+.2f} s after readiness")


def full(daemon):
    """Others subscribe on every place while the server is away. Companion returns to that, and must
    neither get in nor give up: it polls again, by itself, once they have left."""
    line = Line()
    line.ask("FUNCTION PreviewInput Input=3", DONE)
    line.ask("FUNCTION Cut", DONE)
    line.ask("FUNCTION PreviewInput Input=4", DONE)
    line.sock.close()
    time.sleep(0.1)
    app, log = companion(daemon.tcp, "full", "3", "4")
    until("Companion before the restart", lambda: "READY" in heard(log))
    daemon.stop()
    daemon.start()
    # It tries every two seconds, and the first of these come within milliseconds.
    crowd = [Line(greet=False) for _ in range(PLACES)]
    served = 0
    for one in crowd:
        one.sock.settimeout(0.5)
        try:
            served += one.take(len(vmix.HELLO)) == vmix.HELLO
            one.say("SUBSCRIBE TALLY")
        except TimeoutError:
            pass
    check(served == PLACES, "strangers fill the listener before Companion is back", served, heard(log)[-500:])
    until("Companion dials a full listener", lambda: "WAITING" in heard(log), 20)
    # Longer than two of its attempts.
    time.sleep(5)
    check("POLLED" not in heard(log) and app.poll() is None, "Companion got in or gave up", heard(log)[-800:])
    for one in crowd:
        one.sock.close()
    companion_done(app, log, 60)


def granted(daemon):
    # The journal hashes what a client calls its commands, but not who it was: the vMix adapter, for the principal of this grant.
    edits = lambda: set(re.findall(r"automation:vmix-8-[0-9a-f]{64}", daemon.journal()))
    check(not edits(), "no edit as graphics before the grant", edits())
    line = Line()
    check(daemon.health()["vmix_tcp_role"] == "operator+graphics", "the role in the status", daemon.health())
    check("trusts all local processes as operator+graphics (--vmix-tcp-role)" in daemon.text(), "the role on stderr", daemon.text()[-800:])
    until("the title", lambda: vmix.state(OPERATOR).find(f"inputs/input[@number='{TITLE}']/text") is not None)
    before = vmix.state(OPERATOR).findtext("active")
    line.ask(f"FUNCTION SetText Input={TITLE}&Value=Zoe", DONE)
    line.ask("FUNCTION Cut", DONE)
    root = vmix.state(OPERATOR)
    check(root.findtext("active") != before, "the cut")
    check(root.findtext(f"inputs/input[@number='{TITLE}']/text") == "Zoe", "the text", ET.tostring(root)[:600])
    line.ask("FUNCTION SetInputName Input=2&Value=Wide", DONE)
    for token in (VIEWER, OPERATOR):
        check(vmix.call("SetText", token, Input=str(TITLE), Value="x")[0] == 500, "SetText over HTTP")
    check(len(edits()) == 2, "the journal tells the edits as graphics apart", edits())
    line.sock.close()
    passed("granted role: over one TCP connection SetText, SetInputName and Cut work, HTTP tokens keep their roles, status and stderr name the grant, "
           "the journal has both edits as vMix automation of the graphics role")


def sweep(number):
    """Every documented function over TCP, for either role."""
    refused = {}
    for role in ("operator", "operator+graphics"):
        daemon = Daemon(f"sweep{number}-{role}", native=False)
        daemon.start("--vmix-tcp-role", role)
        line = Line()
        refused[role] = []
        # Taking the input away leaves nothing to ask about, so that comes last.
        for name in sorted(vmix.NAMES, key=lambda one: one == "RemoveInput"):
            line.say(f"FUNCTION {name} Input=1&Value=1")
            got = line.line()
            check(got.startswith((b"FUNCTION OK ", b"FUNCTION ER ")) and b"unknown function" not in got, name, got)
            if b"forbidden" in got or b"permission_denied" in got:
                refused[role].append(name)
        there = lambda: len(vmix.state(OPERATOR).findall("inputs/input[@number='1']"))
        # After every other function the input may be in a scene, an alias, a shortcut or a grade: the show then refuses, and not the role.
        if "graphics" in role:
            kept = got.startswith(b"FUNCTION ER conflict")
            check((got == DONE or kept) and there() == (1 if kept else 0), "RemoveInput for " + role, got, there())
        else:
            check(got == FORBIDDEN and there() == 1, "RemoveInput for " + role, got, there())
        line.sock.close()
        daemon.stop()
    check(len(refused["operator"]) > 50 and not refused["operator+graphics"], "roles", len(refused["operator"]), refused["operator+graphics"])
    passed(f"functions: of all {len(vmix.NAMES)} over TCP the role refuses {len(refused['operator'])} to operator and none to operator+graphics")


def misused():
    for words, why in ((["--vmix-tcp-role", "admin"], "never grants admin"), (["--vmix-tcp-role", "root"], "expects viewer, operator")):
        done = subprocess.run([BIN + "/freemixd", "serve", WORK + "/never.freemix", "--sim", "--port", "1", "--vmix-port", "0", *words], capture_output=True, text=True, timeout=20)
        check(done.returncode == 2 and why in done.stderr and not os.path.exists(WORK + "/never.freemix"), "a bad role", done.returncode, done.stderr)
    passed("bad roles: admin and unknown words end the launch with exit 2 before anything is created")


def no_secrets(daemon):
    for path in glob.glob(daemon.dir + "/**/*", recursive=True):
        if os.path.isfile(path) and not path.endswith(".mp4"):
            with open(path, "rb") as f:
                body = f.read()
            check(not any(token.encode() in body for token in (OPERATOR, VIEWER, ADMIN)), "a token on disk", path)


def run(number):
    print(f"--- run {number}", flush=True)
    daemon = Daemon(f"run{number}")
    daemon.start()
    daemon.add_title()
    tokens(daemon)
    document()
    ungranted(daemon)
    recorded(daemon)
    time.sleep(0.3)
    if DIST:
        app, log = companion(daemon.tcp, "daemon")
        companion_done(app, log, 60)
        time.sleep(0.3)
    restarted(daemon)
    if DIST:
        time.sleep(0.3)
        full(daemon)
    daemon.stop()
    daemon.start("--vmix-tcp-role", "operator+graphics")
    granted(daemon)
    took, _ = daemon.stop()
    no_secrets(daemon)
    passed(f"stop: SIGTERM ends it in {took:.2f} s with exit 0 and no process left over")
    sweep(number)


try:
    vmix.NAMES = open("tools/e2e/vmix_functions_29.txt").read().split()
    misused()
    for number in range(1, RUNS + 1):
        run(number)
    print(f"PASS vmix_daemon: {RUNS} runs in a row" if DIST else f"PASS all but Companion: {RUNS} runs in a row", flush=True)
finally:
    for p in RUNNING:
        if p.poll() is None:
            p.kill()
            p.wait()
