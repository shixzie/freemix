"""Judges a real freemixd that is fed input on which its checker traps, hangs or runs out of time."""
import base64, hashlib, http.client, io, json, os, secrets, shutil, signal, socket, statistics, struct, subprocess, sys, threading, time, zipfile, zlib
from program_film import whole_film

BIN, WORK = sys.argv[1], sys.argv[2]
MARK = "VET" + secrets.token_hex(6)
faults = []


def check(good, what):
    if not good:
        faults.append(what)
        print("   ! " + what)
    return good


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def tree(folder):
    """Name and digest of every file, but not the lock that whoever looks must take."""
    out = {}
    for at, _, names in os.walk(folder):
        for name in names:
            path = os.path.join(at, name)
            with open(path, "rb") as f: out[os.path.relpath(path, folder)] = hashlib.sha256(f.read()).hexdigest()
    return {k: v for k, v in out.items() if k != ".writer.lock"}


def saved(show):
    """The files of a running show that change only with an edit or a script. Beside them the daemon writes the position of the
    show into journal/journal_progress once a second, through a file with a name of its own."""
    lasting = ("journal.log", "script_runs", "script_log.1.jsonl", "script_log.jsonl")
    out = {}
    for at, _, names in os.walk(show):
        for name in names:
            path = os.path.relpath(os.path.join(at, name), show)
            if path == ".writer.lock" or (path.startswith("journal/") and name not in lasting): continue
            try:
                with open(os.path.join(at, name), "rb") as f: out[path] = hashlib.sha256(f.read()).hexdigest()
            # Some other file's copy that was just put in place.
            except FileNotFoundError: pass
    return out


def at_rest(show):
    """`saved`, once the daemon has written what it owes: an accepted change can make it write the journal and project.json anew a moment after its answer."""
    for _ in range(20):
        first = saved(show); time.sleep(1); then = saved(show)
        if first == then: return then
    raise SystemExit("FAIL the files of the show do not come to rest: %s" % differ(first, then))


def differ(a, b): return sorted(k for k in a.keys() | b.keys() if a.get(k) != b.get(k))


class Daemon:
    def __init__(self, bundle, mark=MARK, media=True, more=(), env_more={}):
        self.log = bundle + ".log"
        open(self.log, "w").close()
        self.http, control = free_port(), free_port()
        self.control = "127.0.0.1:%d" % control
        self.admin, self.viewer, self.operator = (secrets.token_hex(32) for _ in range(3))
        env = {k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}
        env.update(HOME=WORK, FREEMIX_OPERATOR_TOKEN=self.operator, FREEMIX_VIEWER_TOKEN=self.viewer, FREEMIX_ADMIN_TOKEN=self.admin)
        if mark: env["FREEMIX_VET_SELFTEST"] = mark
        env.update(env_more)
        began = time.monotonic()
        with open(self.log, "ab") as out:
            self.child = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media" if media else "--sim", "--port", str(self.http),
                                           "--control-listen", self.control, *more], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        while self.status() is None:
            if self.child.poll() is not None: raise RuntimeError("the daemon ended with %s: %s" % (self.child.returncode, self.said()[-600:]))
            if time.monotonic() - began > 100: raise RuntimeError("the daemon does not answer: " + self.said()[-600:])
            time.sleep(0.005)
        self.ready = time.monotonic() - began

    def get(self, path, token=None):
        link = http.client.HTTPConnection("127.0.0.1", self.http, timeout=10)
        link.request("GET", path, headers={"Authorization": "Bearer " + (token or self.viewer)})
        answer = link.getresponse()
        return json.loads(answer.read()) if answer.status == 200 else None

    def status(self):
        try: return self.get("/api/status")
        except OSError: return None

    def said(self):
        with open(self.log, errors="replace") as f: return f.read()

    def end(self):
        self.child.send_signal(signal.SIGTERM)
        try: return self.child.wait(30)
        except subprocess.TimeoutExpired:
            self.child.kill()
            return "killed"


def runs(d, what):
    """The show's frame goes on."""
    a = d.status()
    time.sleep(0.3)
    b = d.status()
    check(a and b and d.child.poll() is None, what + ": the daemon runs")
    return b


# ------------------------------------------------------------------ opening a project

def nice(pid):
    """As the kernel tells it."""
    try:
        with open("/proc/%s/stat" % pid) as f: return int(f.read().rsplit(")", 1)[1].split()[16])
    except (OSError, IndexError): return None


class Priorities(threading.Thread):
    """The nice values of the children that try what a daemon reads at its start, by kind. Nobody knows that daemon's number yet.
    A child of the kind `cut` is killed when it has been seen often enough, which saves the rest of its time."""

    def __init__(self, cut=None):
        super().__init__(daemon=True)
        self.on, self.seen, self.cut = True, {}, cut
        self.start()

    def run(self):
        while self.on:
            for line in subprocess.run(["pgrep", "-a", "-f", "try-input (project|checkpoint|social|catalogue)$"], capture_output=True, text=True).stdout.splitlines():
                pid, kind = line.split()[0], line.split()[-1]
                try: ours = b"FREEMIX_VET_SELFTEST=" + MARK.encode() in open("/proc/%s/environ" % pid, "rb").read()
                except OSError: continue
                value = nice(pid) if ours else None
                # None: it has ended since.
                if value is None: continue
                self.seen.setdefault(kind, []).append(value)
                if kind == self.cut and len(self.seen[kind]) >= 10:
                    try: os.kill(int(pid), signal.SIGKILL)
                    except OSError: pass
            time.sleep(0.2)

    def judge(self, *kinds):
        """Ends it. A check of some seconds is seen many times; its first moments, before the child could set anything, are not enough."""
        self.on = False
        self.join(5)
        for kind in kinds:
            seen = self.seen.get(kind, [])
            check(len(seen) > 5 and set(seen[3:]) == {nice(os.getpid())}, "no show runs yet, so the check of a %s steps back behind nothing: %s" % (kind, seen[:20]))


def opening():
    print("== opening a project")
    show = WORK + "/show.freemix"
    d = Daemon(show)
    name = d.status()["show_name"]
    d.end()
    os.makedirs(show + "/journal", exist_ok=True)
    # A file that the daemon reads and that harms nothing without the switch: a bad line of the old log is skipped.
    note = show + "/journal/script_log.1.jsonl"
    times = {}
    for word, reason, words in (("trap", "checker_failed", "it made the checker fail"), ("slow", "checker_too_slow", "it took the checker too long")):
        with open(note, "w") as f: f.write("%s-%s" % (MARK, word))
        before = tree(show)
        for turn in range(3 if word == "trap" else 1):
            began, priorities = time.monotonic(), Priorities()
            try: d = Daemon(show)
            except RuntimeError as e:
                priorities.judge()
                # The child gets 20 s of processor time and 30 s on the clock. On a full machine the clock runs out first, which
                # says nothing about the project: then there is no stand-in, and the daemon ends.
                check(word == "slow" and "the project was not opened: the checker did not get enough processor time" in str(e), "opening/%s: %s" % (word, e))
                check(tree(show) == before, "opening/%s: the project is as it was" % word)
                print("   the machine was too busy for the check of 20 s, and the daemon said so")
                times.setdefault(word, []).append(time.monotonic() - began)
                continue
            priorities.judge(*(["project"] if word == "slow" else []))
            s = runs(d, "opening/" + word)
            times.setdefault(word, []).append(d.ready)
            check(s["show_name"] == "NOT OPENED: show.freemix", "opening/%s: the desks are told: %s" % (word, s["show_name"]))
            said = d.said()
            check("NOT OPENED: " + words in said and "reason=%s\t" % reason in said, "opening/%s: the log tells: %s" % (word, said[-400:]))
            code = d.end()
            check(code == 0, "opening/%s: the stand-in ends well: %s" % (word, code))
            check(tree(show) == before, "opening/%s: the project is as it was" % word)
    # The file that is slow to read is still there.
    before, priorities = tree(show), Priorities(cut="checkpoint")
    d = Daemon(show, more=("--recover-to-checkpoint",))
    priorities.judge("checkpoint")
    check(runs(d, "opening/checkpoint")["show_name"] == "NOT OPENED: show.freemix", "opening/checkpoint: a stand-in runs")
    d.end()
    check(tree(show) == before, "opening/checkpoint: nothing was given up of a project that was not opened")
    os.remove(note)
    d = Daemon(show)
    check(d.status()["show_name"] == name and "NOT OPENED" not in d.said(), "opening: the repaired project opens again")
    d.end()
    # Without the switch the marker is only text.
    with open(note, "w") as f: f.write(MARK + "-trap")
    d = Daemon(show, mark="")
    check(d.status()["show_name"] == name, "opening: without the test switch the marker means nothing")
    times["plain"] = [d.ready]
    d.end()
    os.remove(note)
    print("   ready after: plain %.0f ms, stand-in after a trap %.0f ms, after the time limit %.1f s" % (
        times["plain"][0] * 1000, statistics.median(times["trap"]) * 1000, times["slow"][0]))


def bare():
    """Without project.json there is nothing to give to a child. The daemon must not make a project around such files and read them itself."""
    print("== a folder without project.json")
    for name in ("script_runs", "script_log.jsonl", "script_log.1.jsonl", "journal_progress", "journal_timers", "journal.log"):
        folder = WORK + "/bare-%s.freemix" % name
        os.makedirs(folder + "/journal")
        with open(folder + "/journal/" + name, "w") as f: f.write(MARK + "-trap")
        before = tree(folder)
        try:
            d = Daemon(folder)
            opened = d.said()
            d.end()
            check(False, "bare/%s: it was opened: %s" % (name, opened[-300:]))
        except RuntimeError as e: check("ended with 1" in str(e) and "project.json is missing" in str(e), "bare/%s: refused with the reason: %s" % (name, str(e)[-300:]))
        check(tree(folder) == before, "bare/%s: the folder is as it was" % name)


# ------------------------------------------------------------------ what a child costs

def pack(folder):
    out = b""
    for at, _, names in os.walk(folder):
        for name in sorted(names):
            path = os.path.join(at, name)
            rel = os.path.relpath(path, folder).encode()
            if name.startswith("."): continue
            with open(path, "rb") as f: data = f.read()
            out += struct.pack("<Q", len(rel)) + rel + struct.pack("<Q", len(data)) + data
    return out


def one(kind, data, env=None):
    began = time.perf_counter()
    p = subprocess.Popen([BIN + "/freemixd", "try-input", kind], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE, env=env or {})
    try:
        p.stdin.write(data)
        p.stdin.close()
    except BrokenPipeError: pass
    # Its peak, as often as it can be seen: what `wait` tells also counts this process, from before the exec.
    peak = 0
    while p.poll() is None:
        try: peak = max(peak, next((int(l.split()[1]) // 1024 for l in open("/proc/%d/status" % p.pid) if l.startswith("VmHWM")), 0))
        except OSError: pass
    return p.returncode, (time.perf_counter() - began) * 1000, peak, p.stderr.read()


def samples():
    cube = "LUT_3D_SIZE %d\n"
    cubes = [cube % n + "".join("%.4f %.4f %.4f\n" % (r / (n - 1), g / (n - 1), b / (n - 1)) for b in range(n) for g in range(n) for r in range(n)) for n in (33, 65)]
    font = "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"
    faces = [open(font, "rb").read()] if os.path.exists(font) else [b"\0\1\0\0"]
    words = open("locale/ar.po", "rb").read() if os.path.exists("locale/ar.po") else b'msgid "a"\nmsgstr "b"\n'
    # A new title of the largest preset, drawn twice.
    title = json.dumps({"design": None, "sent": None, "command": create(41, "Score", "ScoreBug")["TitleDesign"]["operation"]})
    return [("project", pack(WORK + "/show.freemix")), ("playlist", ("#EXTM3U\n" + "C:\\États.mp4\n" * 500).encode()), ("lut", cubes[0].encode()), ("lut", cubes[1].encode()),
            ("picture", big_png(1920, 1080)), ("picture", big_png(3840, 2160)), ("module", module("m")), ("catalogue", words), ("font", faces[0]),
            ("edit", title.encode()), ("template", b"{}"), ("pdf", pdf(200)), ("pptx", pptx(200)), ("odp", b"PK\3\4")]


def real_samples():
    """What other programs made: FM_VET_SAMPLES is a folder of such files, see vet_samples.sh."""
    folder = os.environ.get("FM_VET_SAMPLES")
    if not folder: return
    kinds = {".odp": "odp", ".pptx": "pptx", ".pdf": "pdf", ".ttf": "font", ".otf": "font", ".ttc": "font", ".png": "picture", ".jpg": "picture", ".fmtitle": "template"}
    for name in sorted(os.listdir(folder)):
        with open(folder + "/" + name, "rb") as f: data = f.read()
        yield kinds[os.path.splitext(name)[1]], data, name


def costs():
    print("== one child, 20 times each")
    for kind, data, *name in [*samples(), *real_samples()]:
        rows = [one(kind, data) for _ in range(20)]
        ms = sorted(r[1] for r in rows)
        print("   %-10s %8d bytes  median %6.1f ms  worst %6.1f ms  %4d MiB  status %s  %s" % (kind, len(data), ms[10], ms[-1], max(r[2] for r in rows), sorted({r[0] for r in rows}), "".join(name)))
        check({r[0] for r in rows} == {0}, "%s: harmless input ends well: %s" % (kind, rows[0][3][-300:]))
        code = one(kind, data + (MARK + "-trap").encode(), {"FREEMIX_VET_SELFTEST": MARK})[0]
        check(code not in (0, 1, 2, 3), "%s: a trap shows in the status: %s" % (kind, code))
    check(one("selftest-trap", b"")[0] not in (0, 1, 2, 3), "selftest-trap traps")
    check(one("nonsense", b"")[0] == 2, "an unknown kind is refused")


def report(kind, data):
    """What the child says it did: bytes, unit, count, verdict; or None."""
    code, ms, mib, said = one(kind, data)
    rows = [l.split("\t") for l in said.decode("utf-8", "replace").split("\n") if l.startswith("FREEMIX_TRIED\t")]
    if code != 0 or len(rows) != 1: return None
    r = dict(c.split("=", 1) for c in rows[0][1:])
    return int(r["bytes"]), r["unit"], int(r["walked"]), r["verdict"]


def functions(n):
    part = lambda kind, body: bytes([kind]) + leb(len(body)) + body
    return b"\0asm\1\0\0\0" + part(1, b"\1\x60\0\0") + part(3, leb(n) + b"\0" * n) + part(7, b"\1\3run\0\0") + part(10, leb(n) + b"\2\0\x0b" * n)


def odp(slides):
    out = io.BytesIO()
    names = " ".join('xmlns:%s="urn:oasis:names:tc:opendocument:xmlns:%s:1.0"' % (a, b) for a, b in (("office", "office"), ("draw", "drawing"), ("text", "text"), ("style", "style")))
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("mimetype", "application/vnd.oasis.opendocument.presentation", zipfile.ZIP_STORED)
        z.writestr("content.xml", '<?xml version="1.0" encoding="UTF-8"?><office:document-content %s><office:body><office:presentation>%s</office:presentation></office:body></office:document-content>' %
                   (names, "".join('<draw:page draw:name="p%d"/>' % i for i in range(slides))))
    return out.getvalue()


def glyphs(font):
    """Of the first face, as its maxp table says."""
    start = struct.unpack(">I", font[12:16])[0] if font[:4] == b"ttcf" else 0
    for i in range(struct.unpack(">H", font[start + 4:start + 6])[0]):
        row = font[start + 12 + 16 * i:start + 28 + 16 * i]
        if row[:4] == b"maxp":
            at = struct.unpack(">I", row[8:12])[0]
            return struct.unpack(">H", font[at + 4:at + 6])[0]


def feed(kind, body, **more):
    note = json.dumps(dict({"kind": kind, "text": None, "index": 0, "columns": [], "column": None, "equals": "", "limit": 0}, **more)).encode()
    return struct.pack(">I", len(note)) + note + body


def whole():
    """The child says how far it read, so a reader that gives up early cannot pass for one that read it all."""
    print("== the checker read the whole file")
    known = {("lut", 0): 33 ** 3, ("lut", 1): 65 ** 3, ("picture", 0): 1920 * 1080, ("picture", 1): 3840 * 2160, ("pdf", 0): 200, ("pptx", 0): 200}
    rows, seen = [], {}
    for kind, data in samples():
        n = seen[kind] = seen.get(kind, -1) + 1
        if (kind, n) in known: rows.append((kind, data, known[(kind, n)]))
        elif kind == "project":
            shown = json.load(open(WORK + "/show.freemix/project.json"))
            rows.append((kind, data, len(shown.get("project", shown)["inputs"])))
        elif kind == "catalogue": rows.append((kind, data, data.count(b"\nmsgctxt ")))
        elif kind == "edit": rows.append((kind, data, 1))
    for kind, data, name in real_samples():
        if kind == "font": rows.append((kind, data, glyphs(data)))
        elif name.startswith("slides200"): rows.append((kind, data, 200))
    script = "\n".join('let x%d = 1' % i for i in range(200)).encode()
    rows += [("odp", odp(120), 120), ("module", functions(400), 400), ("playlist", ("#EXTM3U\n" + "C:\\États.mp4\n" * 250).encode(), 250), ("script", struct.pack("<Q", len(script)) + script, 200),
             ("script", struct.pack("<Q", len(script)) + script + functions(50), 250), ("template", open("tools/e2e/vet_scorebug.fmtitle", "rb").read(), 1),
             ("feed", feed("html", b"<table><tr><th>a</th></tr>" + b"<tr><td>1</td></tr>" * 250 + b"</table>"), 250),
             ("feed", feed("xml", b"<r>" + b"<i><v>1</v></i>" * 250 + b"</r>", text="/r/i"), 250)]
    # Only what a file of that kind cannot tell: how many layers a template makes, and how long a journal is.
    least = ("project", "edit", "template")
    for kind, data, wanted in rows:
        got = report(kind, data)
        good = got is not None and got[0] == len(data) and got[3] == "taken" and (got[2] >= wanted if kind in least else got[2] == wanted)
        check(good, "%s: %s of %d wanted, said %s" % (kind, got and got[1], wanted, got))
        half = report(kind, data[:len(data) // 2])
        # Of a PDF only the tree of its pages is read here, and that may lie in the first half; `pdftoppm` or `mutool` draws them.
        less = half is not None and got is not None and (half[3] == "refused" or half[2] < got[2] or kind == "pdf")
        check(less and half[0] == len(data) // 2, "%s: half of the file: %s" % (kind, half))
        print("   %-10s %8d bytes: %s %s; half of it: %s %s" % (kind, len(data), got and got[2], got and got[1], half and half[3], half and half[2]))


# ------------------------------------------------------------------ commands of a running show

SAID = "this file made the checker fail; it was not loaded"


class Control(threading.Thread):
    """One control session."""

    def __init__(self, d):
        super().__init__(daemon=True)
        host, port = d.control.split(":")
        self.s = socket.create_connection((host, int(port)), 5)
        self.s.settimeout(None)
        self.lines, self.cond, self.n = [], threading.Condition(), 0
        self.s.sendall(("Bearer %s\n" % d.admin).encode())
        self.start()
        self.send({"Handshake": {"0": {"protocol": VERSION, "build": "e2e", "client_type": "Cli", "desired_role": "Admin", "resume_cursor": None}}})
        self.wait("HandshakeResponse")

    def run(self):
        try:
            for raw in self.s.makefile("rb"):
                message = json.loads(raw)
                # A command's answer is a line of another kind.
                message = message.get("Server", {}).get("0") or message
                if "HeartbeatRequest" in message or "Heartbeat" in message:
                    beat = message.get("HeartbeatRequest") or message.get("Heartbeat")
                    beat = beat["0"]
                    self.send({"HeartbeatAcknowledgement": {"0": {"server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.time() * 1000)}}})
                    continue
                if any(k in message for k in ("MonitorFrame", "AudioMeters", "Event", "Snapshot", "InputAvailability", "Levels")): continue
                with self.cond:
                    self.lines.append(json.dumps(message))
                    self.cond.notify_all()
        except (OSError, ValueError): pass

    def send(self, message):
        with self.cond: self.s.sendall((json.dumps({"Client": {"0": message}}) + "\n").encode())

    def wait(self, text, seconds=60):
        end = time.monotonic() + seconds
        with self.cond:
            while True:
                for i, line in enumerate(self.lines):
                    if text in line: return json.loads(self.lines.pop(i))
                    if '"Error"' in line and '"request_id": null' in line: raise RuntimeError("the daemon did not understand: " + line[:600])
                if time.monotonic() > end: raise RuntimeError("no answer with %s; last %s" % (text, [l[:300] for l in self.lines[-3:]]))
                self.cond.wait(max(0.01, end - time.monotonic()))

    def begin(self, payload, revision, key=None):
        self.n += 1
        name = "c%d-%s" % (self.n, secrets.token_hex(4))
        self.send({"Command": {"0": {"protocol": VERSION, "id": name, "idempotency_key": key or "k" + name, "expected_revision": revision,
                                     "deadline_ms": None, "payload": payload}}})
        return name

    def end(self, name, seconds=60):
        """("ok", revision), or ("no", code, message, retryable)."""
        found = self.wait('"id": "%s"' % name, seconds)["result"]
        if "Accepted" in found: return ("ok", found["Accepted"]["revision"])
        r = found["Rejected"]
        return ("no", r["code"], r["message"], r["retryable"])

    def ask(self, payload, revision, key=None): return self.end(self.begin(payload, revision, key))

    def request(self, name, body):
        self.n += 1
        ident = "r%d-%s" % (self.n, secrets.token_hex(4))
        self.send({name: {"0": dict(body, request_id=ident)}})
        return self.wait('"request_id": "%s"' % ident)


def protocol():
    """Named once, in the protocol's own source."""
    import re
    text = "".join(open("pkgs/protocol/" + f).read() for f in sorted(os.listdir("pkgs/protocol")) if f.endswith(".blood") and "test" not in f)
    major = re.search(r"PROTOCOL_MAJOR: \w+ = (\d+)", text)
    minor = re.search(r"PROTOCOL_MINOR: \w+ = (\d+)", text)
    return {"major": int(major.group(1)), "minor": int(minor.group(1))}


VERSION = protocol()


class Watch(threading.Thread):
    """Asks for the frame number all the time: it must go on, and the answers, which come from the loop that runs
    the show, must not be late. With every answer it notes what the kernel counted for the show's thread, so that a
    stand tells a show that waited for a processor from one that was held."""

    def __init__(self, d):
        super().__init__(daemon=True)
        self.d, self.on, self.rows, self.own = d, True, [], ""
        self.skipped = d.get("/api/audio/meters")["skipped_ticks"]
        self.start()

    def thread(self, path):
        """Milliseconds on a processor and in line for one, since the thread began."""
        with open(path) as f: ran, waited = f.read().split()[:2]
        return int(ran) / 1e6, int(waited) / 1e6

    def run(self):
        self.own = "/proc/self/task/%d/schedstat" % threading.get_native_id()
        link = http.client.HTTPConnection("127.0.0.1", self.d.http, timeout=10)
        while self.on:
            began = time.perf_counter()
            try:
                link.request("GET", "/api/status", headers={"Authorization": "Bearer " + self.d.viewer})
                frame = json.loads(link.getresponse().read())["frame"]
            except (OSError, http.client.HTTPException, ValueError, KeyError): return
            now = time.perf_counter()
            try: spent = self.thread("/proc/%d/task/%d/schedstat" % (self.d.child.pid, self.d.child.pid)) + self.thread(self.own)
            except OSError: return
            self.rows.append((now, frame, (now - began) * 1000, spent, time.time()))
            time.sleep(0.002)

    def stop(self, what):
        """Milliseconds: the median answer, the worst one, and the longest time without a new frame."""
        self.on = False
        self.join(12)
        held, last, stand = 0.0, self.rows[0], (self.rows[0], self.rows[0])
        for row in self.rows:
            if row[1] != last[1]:
                if row[0] - last[0] > held: held, stand = row[0] - last[0], (last, row)
                last = row
        first, end = self.rows[0], self.rows[-1]
        frames, (a, b) = max(1, end[1] - first[1]), stand
        ran, waited, own_ran, own_waited = (y - x for x, y in zip(a[3], b[3]))
        print("   %s: %d frames in %.1f s, %d ticks left out; the show's thread ran %.1f ms and stood in line %.1f ms for each frame" % (what, frames,
            end[0] - first[0], self.d.get("/api/audio/meters")["skipped_ticks"] - self.skipped, (end[3][0] - first[3][0]) / frames, (end[3][1] - first[3][1]) / frames))
        print("   its longest stand, %.0f ms up to %.3f: the show's thread ran %.0f ms, stood in line %.0f ms, slept %.0f ms, and the frame number went on by %d; this watcher stood in line %.0f ms, its slowest answer in there took %.0f ms" % (
            held * 1000, b[4], ran, waited, max(0, held * 1000 - ran - waited), b[1] - a[1], own_waited, max(x[2] for x in self.rows if a[0] < x[0] <= b[0]) if held else 0))
        ms = [r[2] for r in self.rows]
        check(self.d.child.poll() is None and held < 0.2 and self.rows[-1][1] > self.rows[0][1], what + ": the frame counter went on; longest stand %.0f ms" % (held * 1000))
        return statistics.median(ms), max(ms), held * 1000


def counts(d): return d.get("/api/media/status").get("checked") or {}


def leb(n):
    out = b""
    while True:
        out += bytes([n & 127 | (128 if n > 127 else 0)])
        n >>= 7
        if not n: return out


def module(mark):
    part = lambda kind, body: bytes([kind]) + leb(len(body)) + body
    return (b"\0asm\1\0\0\0" + part(1, b"\1\x60\0\0") + part(3, b"\1\0") + part(7, b"\1\3run\0\0") + part(10, b"\1\2\0\x0b") + part(0, b"\x04mark" + mark.encode()))


PICTURE = '<p:pic><p:nvPicPr><p:cNvPr id="2" name="P"/></p:nvPicPr><p:blipFill><a:blip r:embed="rId9"><a:extLst><a:ext uri="x"><a14:useLocalDpi val="0"/></a:ext></a:extLst></a:blip><a:srcRect/><a:stretch><a:fillRect/></a:stretch></p:blipFill><p:spPr><a:xfrm><a:off x="0" y="0"/><a:ext cx="9144000" cy="6858000"/></a:xfrm><a:prstGeom prst="rect"><a:avLst/></a:prstGeom></p:spPr></p:pic>'
OFFICE = "http://schemas.openxmlformats.org/officeDocument/2006/relationships"


def pptx(slides, mark=""):
    """Slides that are each one picture, which needs no office program to show."""
    out = io.BytesIO()
    with zipfile.ZipFile(out, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("ppt/presentation.xml", "<p:presentation><p:sldIdLst>%s</p:sldIdLst><p:sldSz cx='9144000' cy='6858000'/></p:presentation>" %
                   "".join("<p:sldId id='%d' r:id='rId%d'/>" % (300 + i, i + 1) for i in range(slides)))
        z.writestr("ppt/_rels/presentation.xml.rels", "<Relationships>%s</Relationships>" %
                   "".join("<Relationship Id='rId%d' Type='%s/slide' Target='slides/s%d.xml'/>" % (i + 1, OFFICE, i) for i in range(slides)))
        for i in range(slides):
            z.writestr("ppt/slides/s%d.xml" % i, "<?xml version='1.0'?><p:sld><p:cSld><p:spTree><p:nvGrpSpPr><p:cNvPr id='1' name=''/></p:nvGrpSpPr><p:grpSpPr>"
                       "<a:xfrm><a:off x='0' y='0'/></a:xfrm></p:grpSpPr>%s</p:spTree></p:cSld></p:sld>" % PICTURE)
            z.writestr("ppt/slides/_rels/s%d.xml.rels" % i, "<Relationships><Relationship Id='rId9' Type='%s/image' Target='../media/i%d.png'/></Relationships>" % (OFFICE, i))
            z.writestr("ppt/media/i%d.png" % i, png(str(i), 6))  # As wide and high as a slide
        if mark: z.writestr("mark.txt", mark, zipfile.ZIP_STORED)
    return out.getvalue()


def pdf(pages):
    parts = [b"<</Type/Catalog/Pages 2 0 R>>", b"<</Type/Pages/Count %d/Kids[%s]>>" % (pages, b" ".join(b"%d 0 R" % (i + 3) for i in range(pages)))]
    parts += [b"<</Type/Page/Parent 2 0 R/MediaBox[0 0 640 360]>>"] * pages
    out, at = b"%PDF-1.4\n", []
    for i, part in enumerate(parts):
        at.append(len(out))
        out += b"%d 0 obj\n%s\nendobj\n" % (i + 1, part)
    start = len(out)
    out += b"xref\n0 %d\n0000000000 65535 f \n" % (len(parts) + 1) + b"".join(b"%010d 00000 n \n" % n for n in at)
    return out + b"trailer <</Size %d/Root 1 0 R>>\nstartxref\n%d\n%%EOF\n" % (len(parts) + 1, start)


def big_png(w, h):
    chunk = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + bytes((x * 3 + y) & 255 for x in range(w * 3)) for y in range(h))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows, 1)) + chunk(b"IEND", b"")


def png(mark="", rows=8):
    chunk = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    return (b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 8, rows, 8, 2, 0, 0, 0)) + chunk(b"tEXt", b"Comment\0" + mark.encode()) +
            chunk(b"IDAT", zlib.compress(b"".join(b"\0" + b"\x40\x80\xc0" * 8 for _ in range(rows)))) + chunk(b"IEND", b""))


def rename(name): return [{"Rename": {"name": name}}]
def edit(title, edits): return {"TitleDesign": {"operation": {"Edit": {"input": title, "edits": edits}}}}
def create(title, name, preset="Blank", logo=None):
    return {"TitleDesign": {"operation": {"Create": {"input": title, "name": name, "preset": preset, "width": 640, "height": 360, "logo": logo}}}}
def playlist(text): return {"ListEdit": {"operation": {"input": 40, "operation": {"ImportM3u": {"text": text, "folder": "", "index": None}}}}}
def lut(name, file): return {"Grade": {"operation": {"operation": {"LutImport": {"name": name, "asset": "asset://looks/" + file}}}}}


def send_module(c, data):
    return c.request("ScriptDeskRequest", {"module": {"sha256": hashlib.sha256(data).hexdigest(), "bytes": len(data), "offset": 0, "data": base64.b64encode(data).decode()}})


def commands():
    print("== commands of a running show")
    show = WORK + "/live.freemix"
    d = Daemon(show)
    os.makedirs(show + "/assets/looks", exist_ok=True)
    c = Control(d)
    watch = Watch(d)
    now = lambda: d.status()["revision"]

    def refused(what, answer):
        check(answer[0] == "no" and answer[1] == "checker_failed" and SAID in answer[2] and answer[3] is False, "%s: refused with the message: %s" % (what, answer))

    def accepted(what, answer): check(answer[0] == "ok", "%s: taken: %s" % (what, answer))

    accepted("a new title", c.ask(create(41, "First"), now()))
    accepted("a title edit", c.ask(edit(41, rename("Second")), now()))
    text = "%s-trap" % MARK
    base, before, was = now(), at_rest(show), counts(d)
    key = "again-" + secrets.token_hex(4)
    refused("a title edit", c.ask(edit(41, rename(text)), base, key))
    refused("the same edit under the same key", c.ask(edit(41, rename(text)), base, key))
    refused("the same edit under a new key", c.ask(edit(41, rename(text)), base))
    then = counts(d)
    check(then.get("tried", 0) - was.get("tried", 0) == 1 and then.get("known", 0) - was.get("known", 0) == 2, "one child, and two answers from the cache: %s then %s" % (was, then))
    refused("a new title", c.ask(create(42, text), base))
    sent = json.dumps(rename(text)).encode()
    piece = {"sha256": hashlib.sha256(sent).hexdigest(), "bytes": len(sent)}
    c.request("TitleDesignRequest", {"query": {"input": 41, "part": "Overview", "offset": 0}, "piece": dict(piece, offset=0, data=base64.b64encode(sent).decode())})
    refused("a title edit in pieces", c.ask({"TitleDesign": {"operation": {"EditSent": dict(piece, input=41)}}}, base))
    after = saved(show)
    check(now() == base and after == before, "refused title edits leave the show, its journal and its files as they were: revision %s then %s, changed %s" % (base, now(), differ(before, after)))

    options = {"auto_next": True, "auto_first": False, "loop_list": False, "shuffle_seed": None, "transition": {"kind": "Cut", "duration_frames": 1}}
    accepted("an input", c.ask({"Inputs": {"operation": {"Create": {"input": 40, "name": "Clips", "source": {"Media": {"uri": "asset://first.mp4"}}}}}}, now()))
    accepted("a list", c.ask({"ListEdit": {"operation": {"input": 40, "operation": {"Create": {"items": [{"uri": "asset://first.mp4", "title": None, "mark_in": 0, "mark_out": None}], "options": options}}}}}, now()))
    base = now()
    refused("a playlist", c.ask(playlist("#EXTM3U\n# %s\na.mp4\n" % text), base))
    accepted("a playlist after it", c.ask(playlist("#EXTM3U\n#EXTINF:-1,C:\\États\na.mp4\n"), base))
    plain = c.ask(playlist("https://example.org/a.mp4\n"), now())
    check(plain[0] == "no" and "network address" in plain[2], "a playlist with an ordinary fault gets the ordinary answer: %s" % (plain,))

    cube = "LUT_1D_SIZE 2\n0 0 0\n1 1 1\n"
    for name, more in (("good", ""), ("bad", "# %s\n" % text)):
        with open(show + "/assets/looks/%s.cube" % name, "w") as f: f.write(more + cube)
    base = now()
    answer = c.ask(lut("Bad", "bad.cube"), base)
    check(answer[0] == "no" and SAID in answer[2] and now() == base, "a LUT: refused with the message: %s" % (answer,))
    accepted("a LUT", c.ask(lut("Good", "good.cube"), base))

    before = at_rest(show)
    answer = json.dumps(send_module(c, module(text)))
    after = saved(show)
    check(SAID in answer and after == before, "a module: refused with the message, and no file is left: %s %s" % (differ(before, after), answer[:300]))
    answer = json.dumps(send_module(c, module("fine")))
    check('"problem": null' in answer and '"source": "' in answer, "a module: taken: %s" % answer[:300])

    script = lambda n, source: {"SetScript": {"script": n, "spec": {"name": "S%d" % n, "source": source}, "position": None}}
    refused("a script", c.ask(script(7, "# %s\ncut\n" % text), now()))
    accepted("a script", c.ask(script(7, "cut\n"), now()))
    # A module that somebody puts into the folder while the show runs. No child had it when the show was opened, so the daemon
    # does not read it. It has to be sent: a new start clears away what no script names, see below.
    beside, script_of = {}, lambda digest, data: "# freemix-wasm 1 sha256=%s bytes=%d\nneeds none\nstop\n" % (digest, len(data))
    for name in ("fresh", text):
        data = module(name)
        digest = hashlib.sha256(data).hexdigest()
        place = show + "/assets/" + digest[:2]
        os.makedirs(place, exist_ok=True)
        with open(place + "/" + digest, "wb") as f: f.write(data)
        beside[name] = (place + "/" + digest, script_of(digest, data))
        answer = c.ask(script(8, beside[name][1]), now())
        check(answer[0] == "no" and answer[1] == "not_found" and "send the module first" in answer[2], "a module put beside a running show is not read: %s" % (answer,))
        check(d.child.poll() is None and SAID not in str(answer), "a module put beside a running show: nobody tried it, and the daemon runs")
    # The word traps the reader of any file that is packed at a start.
    os.remove(beside[text][0])

    # Files that a worker reads: only the input that uses one goes without it.
    for name, mark in (("good", ""), ("bad", text)):
        with open(show + "/assets/%s.png" % name, "wb") as f: f.write(png(mark))
    accepted("a title with a picture", c.ask(create(43, "Good logo", "LowerThird", "asset://good.png"), now()))
    accepted("a title with a trapping picture", c.ask(create(44, "Bad logo", "LowerThird", "asset://bad.png"), now()))
    with open(show + "/assets/bad.ttf", "wb") as f: f.write(b"\0\1\0\0" + text.encode())
    accepted("a title", c.ask(create(45, "Bad font"), now()))
    accepted("a title with a trapping font", c.ask(edit(45, [{"Fonts": {"fonts": [{"family": "Bad", "weight": "Regular", "asset": "asset://bad.ttf"}]}}]), now()))
    end = time.monotonic() + 10
    while time.monotonic() < end and not all("a %s made its checker fail" % kind in d.said() for kind in ("picture", "font")): time.sleep(0.05)
    said = d.said()
    for kind in ("picture", "font"): check("a %s made its checker fail" % kind in said, "the log names the %s" % kind)
    time.sleep(0.5)
    median, worst, held = watch.stop("refusals")
    print("   answers of the show's loop: median %.1f ms, worst %.1f ms; longest time without a new frame %.0f ms" % (median, worst, held))

    print("== twenty at once, each until its time limit")
    watch, base, before = Watch(d), now(), counts(d)
    most, run = [0], [True]

    def look():
        while run[0]:
            most[0] = max(most[0], int(subprocess.run("pgrep -P %d -f try-input | wc -l" % d.child.pid, shell=True, capture_output=True, text=True).stdout))
            time.sleep(0.05)
    looker = threading.Thread(target=look)
    looker.start()
    began = time.monotonic()
    names = [c.begin(edit(41, rename("%s-slow %d" % (MARK, i))), base) for i in range(20)]
    answers = []
    for name in names: answers.append(c.end(name, 90))
    took = time.monotonic() - began
    run[0] = False
    looker.join()
    busy = [a for a in answers if a[1] == "checker_busy"]
    # Whichever limit came first: 5 s of processor time, or 10 s on the clock.
    slow = [a for a in answers if a[1] in ("checker_too_slow", "checker_starved")]
    check(all(a[3] == (a[1] == "checker_starved") for a in slow), "only one that was starved is worth another try: %s" % slow)
    print("   used up their processor time: %d; did not get it: %d" % (sum(a[1] == "checker_too_slow" for a in slow), sum(a[1] == "checker_starved" for a in slow)))
    check(len(busy) == 12 and len(slow) == 8 and all(a[3] for a in busy), "eight are tried and twelve told to come again: %s" % [a[1] for a in answers])
    check(0 < most[0] <= 2 and counts(d)["most_at_once"] <= 2, "never more than two children: %d seen" % most[0])
    check(now() == base, "none of them changed the show")
    median, worst, held = watch.stop("twenty at once")
    print("   %.1f s; answers of the show's loop: median %.1f ms, worst %.1f ms; longest time without a new frame %.0f ms" % (took, median, worst, held))
    accepted("an edit after them", c.ask(edit(41, rename("Third")), now()))

    print("== a checker that gets no processor time at all")
    watch, base = Watch(d), now()
    name, child = c.begin(edit(41, rename(MARK + "-slow frozen")), base), ""
    until = time.monotonic() + 5
    while not child and time.monotonic() < until: child = subprocess.run("pgrep -P %d -f try-input" % d.child.pid, shell=True, capture_output=True, text=True).stdout.split()[:1]
    check(bool(child), "a child was there to freeze")
    # The child asks for it before it reads anything.
    while child and nice(child[0]) != 19 and time.monotonic() < until: time.sleep(0.005)
    check(bool(child) and nice(child[0]) == 19 and nice(d.child.pid) == nice(os.getpid()), "the checker steps back behind the show: nice %s, the daemon %s" % (nice(child[0]) if child else None, nice(d.child.pid)))
    began = time.monotonic()
    if child: os.kill(int(child[0]), signal.SIGSTOP)
    answer = c.end(name, 60)
    took = time.monotonic() - began
    median, worst, held = watch.stop("a frozen checker")
    check(answer[1] == "checker_starved" and answer[3] and now() == base, "a frozen checker: refused at its deadline, and the file is not blamed: %s" % (answer,))
    print("   refused after %.1f s; answers of the show's loop: median %.1f ms, worst %.1f ms; longest time without a new frame %.0f ms" % (took, median, worst, held))

    print("== fifty checks against an idle show")
    memory = lambda: int(next(l for l in open("/proc/%d/status" % d.child.pid) if l.startswith("VmRSS")).split()[1]) // 1024
    watch, had = Watch(d), memory()
    time.sleep(6)
    idle = watch.stop("idle")
    watch, was, base, began = Watch(d), counts(d)["tried"], now(), time.monotonic()
    for i in range(50):
        c.ask(edit(41, rename("%s %d" % (text, i))), base)
        time.sleep(0.1)
    busy = watch.stop("fifty checks")
    check(counts(d)["tried"] - was == 50, "fifty children")
    print("   idle:  median %.2f ms, worst %.2f ms, longest frame %.0f ms" % idle)
    print("   fifty: median %.2f ms, worst %.2f ms, longest frame %.0f ms" % busy)
    print("   memory of the daemon: %d MiB before, %d MiB after" % (had, memory()))
    print("   counts: %s" % counts(d))

    # What was saved of all this opens again, and the bad files are found again.
    revision = now()
    check(d.end() == 0, "the daemon ends well")
    d = Daemon(show)
    check(d.status()["revision"] >= revision and "NOT OPENED" not in d.said(), "the show opens again")
    c = Control(d)
    check(not os.path.exists(beside["fresh"][0]), "a module that nothing names is cleared away at a start")
    send_module(c, module("fresh"))
    accepted("a script with the same module, sent", c.ask(script(8, beside["fresh"][1]), now()))
    # A crash of the checker is no outcome that could be unknown: the same key asks again.
    refused("the first edit after a new start", c.ask(edit(41, rename(text)), d.status()["revision"], key))
    c = Control(d)
    c.begin(edit(41, rename("%s-slow end" % MARK)), d.status()["revision"])
    busy = lambda: subprocess.run(["pgrep", "-f", "try-input edit"], capture_output=True, text=True).stdout.split()
    end = time.monotonic() + 5
    while not busy() and time.monotonic() < end: time.sleep(0.01)
    check(len(busy()) == 1, "one child is busy")
    d.child.kill()
    d.child.wait()
    began = time.monotonic()
    while busy() and time.monotonic() < began + 4: time.sleep(0.01)
    check(not busy(), "a busy child ends with a killed daemon")
    print("== a killed daemon: its busy child was gone after %.0f ms" % ((time.monotonic() - began) * 1000))


def starting():
    print("== files that are read at the start")
    folder = WORK + "/words"
    os.makedirs(folder)
    head = 'msgid ""\nmsgstr "Content-Type: text/plain; charset=UTF-8\\n"\n\nmsgid "a"\nmsgstr "b"\n'
    with open(folder + "/de.po", "w") as f: f.write(head)
    with open(folder + "/fr.po", "w") as f: f.write("# %s-trap\n" % MARK + head)
    with open(folder + "/it.po", "w") as f: f.write("# %s-slow\n" % MARK + head)
    show, wall = WORK + "/show.freemix", WORK + "/social.json"
    with open(wall, "w") as f: json.dump({"version": 1, "sources": [{"id": "chat", "irc": {"url": "wss://wall.example.test:6698/", "channel": "#show", "nick": "freemix"}}]}, f)
    os.chmod(wall, 0o600)
    os.makedirs(show + "/assets/social", mode=0o700)
    desk = show + "/assets/social/desk.private"
    with open(desk, "w") as f: f.write("freemix-social 1\n%s-slow\n" % MARK)
    os.chmod(desk, 0o600)
    before, priorities = tree(show + "/assets/social"), Priorities()
    d = Daemon(show, more=("--social", wall), env_more={"FREEMIX_LOCALE_DIR": folder})
    priorities.judge("social", "catalogue")
    runs(d, "files of the start")
    said = [l for l in d.said().splitlines() if "language file" in l and "it.po" in l]
    check(len(said) == 1 and "the checker" in said[0], "language files: the slow one is left out: %s" % said)
    lost = (d.get("/v1/social/desk", d.operator) or {}).get("not_loaded") or {}
    # A machine with no time to spare may have ended the check first. That says nothing about the file, and it stays.
    starved = lost.get("code") == "checker_starved"
    if starved: print("   NOT SHOWN: the check of the saved messages got too little processor time, so nothing here proves that a slow file is set aside")
    told = "the saved messages and the list of blocked people were not loaded: "
    check(told in d.said() and "are damaged" not in d.said(), "saved messages: the log tells, and does not blame the file: %s" % d.said()[-400:])
    check(starved or "The file is called assets/social/desk.damaged now" in d.said(), "saved messages: the log tells its new name: %s" % d.said()[-400:])
    check(starved or lost.get("code") == "checker_too_slow", "saved messages: the desk's API tells why the list of blocked authors is not loaded: %s" % lost)
    check(lost.get("saving") is not starved and lost.get("file") == "assets/social/desk." + ("private" if starved else "damaged"),
          "saved messages: a file that is slow by itself stops no saving: %s" % lost)
    said = [l for l in d.said().splitlines() if "language file" in l and SAID in l]
    check(len(said) == 1 and "fr.po" in said[0], "language files: only the bad one is left out: %s" % said)
    d.end()
    if not starved: os.rename(show + "/assets/social/desk.damaged", desk)
    check(tree(show + "/assets/social") == before, "saved messages: what nobody could judge is not written over")
    shutil.rmtree(show + "/assets/social")



def leftovers():
    print("== what earlier recordings left beside their movies")
    show, rec = WORK + "/left.freemix", WORK + "/left-rec"
    os.makedirs(rec)
    record = ("--record-program", rec + "/program.mp4")
    first = Daemon(show, more=record + ("--record-on-start",))
    end = time.monotonic() + 5
    while not os.path.exists(rec + "/program.mp4") and time.monotonic() < end:
        time.sleep(0.05)
    time.sleep(0.2)
    first.end()
    whole_film(rec + "/program.mp4")
    for name in os.listdir(rec):
        os.remove(rec + "/" + name)
    label, last = "10:00:00:00", 2 ** 64 - 1
    session = lambda name, **more: dict(schema=1, session=name, state="Complete", fps_num=25, fps_den=1, drop_frame=False, start_timecode=label, start_unix_ms=None,
                                        utc_offset_s=None, files=[], switches=[], switches_known_to=0, **more)
    # Its own check adds the frames to the missing ones, and the sum does not fit. That ended the daemon at every start; now it is a bad file.
    large = session("20261229T100002Z")
    large["files"] = [dict(take=1, part=1, role={"Program": {"recorder": 1}}, file="old.mp4", wav=None, reel="A", state="Complete", start_timecode=label, start=0, end=10,
                           frames=last, video=None, audio=None, size=None, sha256=None, gaps=[dict(kind="FramesMissing", start=2, end=4)], gaps_known_to=10)]
    texts = {"freemix-session-20261229T100000Z.json": json.dumps(session("20261229T100000Z")), "freemix-session-20261229T100001Z.json": MARK + "-trap",
             "freemix-session-20261229T100002Z.json": json.dumps(large), "cam.mp4.sync.json": "{}", "old.mp4": MARK + "-trap",
             ".freemix-record-old.mp4.fmr": MARK + "-trap"}
    for name, text in texts.items():
        with open(rec + "/" + name, "w") as f: f.write(text)
    bad = [name for name in texts if "100001Z" in name or name.endswith(".fmr")]
    before = tree(rec)
    d = Daemon(show, more=record)
    runs(d, "recording notes")
    after = tree(rec)
    for name in bad:
        check(after.get(name + ".refused") == before[name] and name not in after, "recording notes: %s has another name and is unchanged: %s" % (name, sorted(after)))
        check("recording notes: %s/%s made the checker fail" % (rec, name) in d.said(), "recording notes: the log names %s: %s" % (name, d.said()[-600:]))
    check(all(after.get(name) == before[name] for name in texts if name not in bad), "recording notes: the others are as they were: %s" % differ(before, after))
    print("   checked: %s" % counts(d))
    d.end()
    d = Daemon(show, more=record)
    check("recording notes" not in d.said(), "recording notes: the next start is quiet: %s" % d.said()[-300:])
    d.end()


def decks():
    print("== a presentation")
    file, show = WORK + "/deck.pptx", WORK + "/deck.freemix"
    with open(file, "wb") as f: f.write(pptx(3, MARK + "-trap"))
    try:
        Daemon(show, more=("--presentation", "50=" + file)).end()
        check(False, "a trapping deck was launched")
    except RuntimeError as e: check(SAID in str(e) and "ended with 1" in str(e), "a launch with a trapping deck ends with the message: %s" % str(e)[-300:])
    with open(file, "wb") as f: f.write(pptx(3))
    d = Daemon(show, more=("--presentation", "50=" + file))
    watch = Watch(d)
    with open(file, "wb") as f: f.write(pptx(4, MARK + "-trap"))
    end = time.monotonic() + 30
    while time.monotonic() < end and "a pptx made its checker fail" not in d.said(): time.sleep(0.1)
    time.sleep(0.5)
    watch.stop("a presentation that changed")
    check(SAID in d.said() or "a pptx made its checker fail" in d.said(), "a new version that traps is left out: %s" % d.said()[-400:])
    check(counts(d).get("refused", 0) == 1, "it is tried once: %s" % counts(d))
    d.end()


try:
    opening()
    bare()
    starting()
    leftovers()
    commands()
    decks()
    costs()
    whole()
except Exception as e:
    import traceback
    traceback.print_exc()
    faults.append(repr(e))
print("faults=%d" % len(faults))
sys.exit(1 if faults else 0)
