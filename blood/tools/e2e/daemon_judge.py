"""Kills the real freemixd under real clients, breaks its disk, and checks what its next run says.

usage: daemon_judge.py crash|errors|power BIN WORK [KILLS]

A lane is one project on disk and three clients that edit it all the time: one `freemix-cli mcp`
process that lives through every restart, one that starts `freemix-cli agent call` for each edit, and
one that starts `freemix-cli remote`. Each edits things of its own, so what they must be is known:
the last edit that was acknowledged, or the one in flight. The judge asks only through the clients.
"""
import collections, hashlib, http.client, json, os, queue, random, re, secrets, shutil, signal, socket, subprocess, sys, threading, time

MODE, BIN, WORK = sys.argv[1:4]
KILLS = int(sys.argv[4]) if len(sys.argv) > 4 else 300
LANES = 4
totals, anomalies, lock = collections.Counter(), [], threading.Lock()
restarts = []


def note(**counts):
    with lock: totals.update(counts)


def anomaly(where, text):
    with lock: anomalies.append("%s: %s" % (where, text))


PORTS_USED, PORTS_LOCK = set(), threading.Lock()


def ports(n):
    """Free ports below the kernel's own range, so that no outgoing connection takes one before the daemon does."""
    out = []
    with PORTS_LOCK:
        while len(out) < n:
            port = 20000 + secrets.randbelow(10000)
            if port in PORTS_USED: continue
            with socket.socket() as s:
                try: s.bind(("127.0.0.1", port))
                except OSError: continue
            PORTS_USED.add(port)
            out.append(port)
    return out


def leb(n):
    out = b""
    while True:
        out += bytes([n & 127 | (128 if n > 127 else 0)])
        n >>= 7
        if not n: return out


def module(mark):
    """A WebAssembly module whose `run` does nothing. The mark makes each one a different asset."""
    part = lambda kind, body: bytes([kind]) + leb(len(body)) + body
    text = b"\x04mark" + mark.encode()
    return (b"\0asm\1\0\0\0" + part(1, b"\1\x60\0\0") + part(3, b"\1\0") + part(7, b"\1\3run\0\0") + part(10, b"\1\2\0\x0b") + part(0, text))


# ------------------------------------------------------------------ clients

# What sending an edit came to.
OK, NO, UNSENT, UNKNOWN = "ok", "no", "unsent", "unknown"


class Op:
    def __init__(self, call, after, revision):
        self.call, self.after, self.revision, self.receipt = call, after, revision, None


class Client:
    """`state` is what the last acknowledged edit left; `pending` the edit without an answer."""
    def __init__(self, lane):
        self.lane, self.n, self.state, self.pending, self.acked = lane, 0, None, None, []

    def agent_answer(self, good, d):
        if good: return OK, d
        if d["code"] in ("unavailable", "connection_failed", "session_limit"): return UNSENT, d
        # The CLI takes a hang-up before the handshake for a refused token. A dying daemon hangs up too; one that
        # lives on has refused a good token.
        if d["code"] == "token_refused" and self.lane.dies(): return UNSENT, d
        return (UNKNOWN if d["unknown"] else NO), d

    def edit(self, method, args, base):
        self.n += 1
        key = "%s-%d-%s" % (self.name, self.n, secrets.token_hex(4))
        return method, dict(args, project=base["project"], log=base["log"], revision=base["revision"], retryKey=key)

    def read(self, method, args={}):
        for _ in range(100):
            word, d = self.ask(method, args)
            if word == OK: return d
            time.sleep(0.1)
        raise RuntimeError("%s cannot read %s: %s" % (self.name, method, d))

    def rows(self, method, args={}):
        out, at = [], 0
        while True:
            d = self.read(method, dict(args, offset=at) if at else args)
            out += next(v for v in d.values() if isinstance(v, list))
            if d.get("next") is None: return out
            at = d["next"]

    def send(self, op): return self.ask(*op.call)

    def retry(self, op, log):
        """A new daemon may still be busy with its last callers; then nothing was sent."""
        for _ in range(20):
            word, d = self.again(op, log)
            if word != UNSENT: break
            note(asked_twice=1)
            time.sleep(0.1)
        return word, d

    def again(self, op, log):
        """The same edit under the same key. The log's name is new in every run of the daemon, and an agent must
        read it again; the answer is the first one apart from that."""
        method, args = op.call
        word, d = self.ask(method, dict(args, log=log))
        return word, dict(d, log=args["log"]) if word == OK else d

    def work(self, stop, faulty):
        """Edits until the daemon goes. In a faulty round a refusal for want of a disk is an answer too."""
        while not stop.is_set():
            word, base = self.ask("show.get", {})
            if word != OK: return
            try: op = self.plan(base)
            except RuntimeError: return
            except OSError:
                # No room for the file this edit would bring in. Go on with the next kind of edit.
                if not faulty: raise
                self.n += 1
                note(no_room_for_a_new_file=1)
                continue
            word, d = self.send(op)
            if word == OK:
                op.receipt, self.state = d, op.after
                self.acked.append(op)
                note(acknowledged=1)
            elif word == NO:
                note(**{"conflict" if d["code"] == "revision_conflict" else "refused_other": 1})
                if d["code"] != "revision_conflict":
                    if not faulty: return anomaly(self.lane.where, "%s: %s refused: %s" % (self.name, op.call[0], d))
                    if self.name != "remote" and d["code"] not in ("unavailable", "refused", "resource_exhausted"): anomaly(self.lane.where, "untyped refusal: %s" % d)
                    return
            elif word == UNKNOWN:
                note(outcome_unknown=1)
                self.pending = op
                return
            elif d["code"] == "session_limit":
                # Nothing was sent. Go on when there is room again: the daemon still has to die at work.
                note(sessions_full=1)
                time.sleep(0.1)
            else: return


class Process(Client):
    """One `freemix-cli agent call` process for each question."""
    name = "agent"

    def ask(self, method, args):
        done = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(args), "--control", self.lane.control,
                               "--project", self.lane.project, "--grant", "graphics-read,edit"], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, env=self.lane.env(FREEMIX_CONTROL_TOKEN=self.lane.admin), timeout=60)
        return self.agent_answer(done.returncode == 0, json.loads(done.stdout if done.returncode == 0 else done.stderr))

    # A title's text, and LUT files that come into the show and leave it again.
    def look(self):
        title = self.read("titles.get", {"title": "5"})
        return {"text": title["fields"][0]["text"], "luts": [(l["lut"], l["name"]) for l in self.rows("grades.luts") if l["name"].startswith("L")]}

    def plan(self, base):
        s = self.state
        if any(l[0] is None for l in s["luts"]): s["luts"] = self.look()["luts"]
        if self.n % 3:
            title = self.read("titles.get", {"title": "5"})
            text = "%s %d" % (self.name, self.n)
            args = {"title": "5", "titleRevision": title["titleRevision"], "fields": [{"field": title["fields"][0]["field"], "text": text}]}
            return Op(self.edit("titles.setFields", args, base), dict(s, text=text), base["revision"])
        if s["luts"]:
            return Op(self.edit("grades.removeLut", {"lut": s["luts"][0][0]}, base), dict(s, luts=s["luts"][1:]), base["revision"])
        name = "L%d" % self.n
        with open(self.lane.bundle + "/assets/looks/%s.cube" % name, "w") as f:
            f.write('TITLE "%s"\nLUT_1D_SIZE 2\n0 0 0\n1 1 %f\n' % (name, 1 - self.n / 1e6))
            # The file is this client's, and so is the duty to see it on the disk before the show names it.
            f.flush()
            os.fsync(f.fileno())
        return Op(self.edit("grades.importLut", {"name": name, "asset": "asset://looks/%s.cube" % name}, base), dict(s, luts=[(None, name)]), base["revision"])


class Session(Client):
    """One MCP process, which is never started again."""
    name = "mcp"

    def __init__(self, lane):
        super().__init__(lane)
        self.serial, self.lines, self.highest = 0, queue.Queue(), 0
        self.process = subprocess.Popen([BIN + "/freemix-cli", "mcp", "--control", lane.control, "--project", lane.project, "--grant", "graphics-read,edit"],
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=open(lane.at + "/mcp.err", "ab"), env=lane.env(FREEMIX_CONTROL_TOKEN=lane.admin))
        threading.Thread(target=lambda: [self.lines.put(l) for l in self.process.stdout], daemon=True).start()
        self.request("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}})
        self.write({"jsonrpc": "2.0", "method": "notifications/initialized"})

    def write(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def request(self, method, params):
        self.serial += 1
        self.write({"jsonrpc": "2.0", "id": self.serial, "method": method, "params": params})
        answer = json.loads(self.lines.get(timeout=60))
        if answer.get("id") != self.serial: raise RuntimeError("the MCP session answers another question: %s" % answer)
        return answer["result"]

    def ask(self, method, args):
        got = self.request("tools/call", {"name": "execute", "arguments": {"code": "return await tools.%s(%s)" % (method, json.dumps(args))}})
        good, data = not got.get("isError"), got["structuredContent"]
        return self.agent_answer(good, data["result"] if good else data)

    # An input's name, and scenes that come and go. Their numbers must never come back.
    def look(self):
        name = next(i["name"] for i in self.rows("inputs.list") if i["id"] == "1")
        return {"name": name, "scenes": [(s["scene"], s["name"]) for s in self.rows("scenes.list") if s["name"].startswith("S")]}

    def plan(self, base):
        s = self.state
        if any(row[0] is None for row in s["scenes"]): s["scenes"] = self.look()["scenes"]
        if self.n % 3 == 0:
            name = "I%d" % self.n
            return Op(self.edit("inputs.rename", {"input": "1", "name": name}, base), dict(s, name=name), base["revision"])
        if s["scenes"]:
            return Op(self.edit("scenes.remove", {"scene": s["scenes"][0][0]}, base), dict(s, scenes=s["scenes"][1:]), base["revision"])
        name = "S%d" % self.n
        return Op(self.edit("scenes.create", {"name": name}, base), dict(s, scenes=[(None, name)]), base["revision"])


class Remote(Client):
    """`freemix-cli remote`: a shortcut, and a script whose module is stored as an asset."""
    name = "remote"

    def ask(self, method, args): return self.lane.agent.ask(method, args)

    def run(self, *words):
        done = subprocess.run([BIN + "/freemix-cli", "remote", self.lane.control, *words, "--json"], stdin=subprocess.DEVNULL, capture_output=True,
                              text=True, env=self.lane.env(FREEMIX_CONTROL_TOKEN=self.lane.admin), timeout=60)
        return done.returncode, done.stdout, done.stderr

    def tell(self, *words):
        for _ in range(40):
            code, out, err = self.run(*words)
            if code == 0: return json.loads(out)
            time.sleep(0.1)
        raise RuntimeError("remote %s: %s" % (words, err))

    def send(self, op):
        code, out, err = self.run(*op.call)
        if code == 0: return OK, {"revision": str(json.loads(out)["revision"])}
        if code == 3: return UNKNOWN, {"code": err}
        if "too many control sessions" in err: return UNSENT, {"code": "session_limit", "text": err}
        if re.search("show changed first|show is at revision|conflict", err): return NO, {"code": "revision_conflict", "text": err}
        return (UNSENT if re.search("connect|reach|closed|refused FREEMIX_CONTROL_TOKEN|did not answer", err) else NO), {"code": err}

    def script_rows(self, d):
        reply = d["reply"]
        return reply.get("rows") or next((v.get("rows", []) for v in reply.values() if isinstance(v, dict)), [])

    def again(self, op, _log):
        """Scripts spell an exact retry in another way than shortcuts."""
        words = ["--repeat" if op.call[0] == "script" and w == "--expect" else w for w in op.call]
        return self.send(Op(words, None, None))

    def look(self):
        keys = self.tell("shortcut", "list")
        rows = keys["shortcuts"] if isinstance(keys, dict) else keys
        script = [r for r in self.script_rows(self.tell("scripts")) if r["script"] == 1]
        return {"shortcut": [r["name"] for r in rows if r["name"].startswith("K")], "script": [r["name"] for r in script]}

    def plan(self, base):
        s = self.state
        self.n += 1
        guard = ["--expect", base["revision"], "--key", "%s-%d-%s" % (self.name, self.n, secrets.token_hex(4))]
        if self.n % 2:
            name = "K%d" % self.n
            words = ["shortcut", "set", "1", "name=" + name] if s["shortcut"] else ["shortcut", "add", "1", name, "do", "cut"]
            return Op((*words, *guard), dict(s, shortcut=[name]), base["revision"])
        name, path = "W%d" % self.n, "%s/m%d.wasm" % (self.lane.at, self.n)
        with open(path, "wb") as f: f.write(module("%s %d" % (self.lane.at, self.n)))
        words = ["script", "edit", "1", "name:" + name, "--wasm", path] if s["script"] else ["script", "create", "--wasm", path, "1", name]
        return Op((*words, *guard), dict(s, script=[name], module=path), base["revision"])


def fits(want, got):
    """A new row's number is known only once it was read."""
    for k, v in got.items():
        w = want[k]
        if isinstance(v, list) and v and isinstance(v[0], tuple):
            if [r[1] for r in w] != [r[1] for r in v] or any(a[0] not in (None, b[0]) for a, b in zip(w, v)): return False
        elif w != v: return False
    return True


# ------------------------------------------------------------------ one project

class Lane:
    def __init__(self, name, folder=None, extra=()):
        self.at = os.path.join(WORK, name)
        os.makedirs(self.at + "/home")
        self.bundle = os.path.join(folder or self.at, name + ".freemix")
        self.where, self.log, self.extra = name, self.at + "/daemon.log", list(extra)
        self.admin, self.viewer = secrets.token_hex(32), secrets.token_hex(32)
        self.http, port, self.http2, port2 = ports(4)
        self.control, self.control2 = "127.0.0.1:%d" % port, "127.0.0.1:%d" % port2
        self.child, self.project, self.revision, self.highest = None, "", 0, collections.Counter()
        self.seen = {}
        self.start()
        os.makedirs(self.bundle + "/assets/looks", exist_ok=True)
        first = subprocess.run([BIN + "/freemix-cli", "agent", "call", "show.get", "{}", "--control", self.control], capture_output=True, text=True,
                               env=self.env(FREEMIX_CONTROL_TOKEN=self.admin))
        self.project = json.loads(first.stdout)["project"]
        self.agent = Process(self)
        base = self.agent.read("show.get")
        word, d = self.agent.ask(*self.agent.edit("designs.create", {"title": "5", "name": "Lower third", "preset": "lower_third", "width": 1920, "height": 1080}, base))
        if word != OK: raise RuntimeError("no title: %s" % d)
        self.revision = int(d["revision"])
        self.clients = [self.agent, Session(self), Remote(self)]
        for c in self.clients: c.state = c.look()

    def env(self, **more):
        return dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=self.at + "/home", **more)

    def launch(self, http, control):
        with open(self.log, "ab") as out:
            return subprocess.Popen([BIN + "/freemixd", "serve", self.bundle, "--native-media", "--port", str(http), "--control-listen", control, *self.extra], stdin=subprocess.DEVNULL,
                                    stdout=out, stderr=out, env=self.env(FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32), FREEMIX_VIEWER_TOKEN=self.viewer, FREEMIX_ADMIN_TOKEN=self.admin, **DAEMON_ENV))

    def answers(self, http):
        try:
            link = http_client(http)
            link.request("GET", "/api/status", headers={"Authorization": "Bearer " + self.viewer})
            return link.getresponse().status == 200
        except OSError: return False

    def start(self, rivals=False):
        """With a rival, two daemons race for the project: one must get it, and the other must say no and end."""
        began = time.monotonic()
        self.child = self.launch(self.http, self.control)
        other = self.launch(self.http2, self.control2) if rivals else None
        while True:
            if self.answers(self.http): break
            if self.child.poll() is not None:
                if other is None or other.poll() is not None: raise RuntimeError("%s: the daemon ends at its start: %s" % (self.where, self.tail()))
                # The rival won. It goes the hard way too, and the first one starts again.
                until = time.monotonic() + 60
                while not self.answers(self.http2) and time.monotonic() < until: time.sleep(0.02)
                other.kill()
                other.wait()
                note(rival_won=1, killed=1)
                self.child, other = self.launch(self.http, self.control), None
            if time.monotonic() - began > 90: raise RuntimeError("%s: the daemon does not answer: %s" % (self.where, self.tail()))
            time.sleep(0.02)
        restarts.append(time.monotonic() - began)
        if other is not None:
            try: code = other.wait(60)
            except subprocess.TimeoutExpired:
                other.kill()
                code = None
            if code in (0, None): anomaly(self.where, "a second writer was let in (%s)" % code)
            note(second_writer_refused=1)

    def tail(self):
        with open(self.log, errors="replace") as f: return f.read()[-900:]

    def dies(self):
        end = time.monotonic() + 1
        while self.child.poll() is None and time.monotonic() < end: time.sleep(0.01)
        if self.child.poll() is not None: note(hung_up_while_dying=1)
        return self.child.poll() is not None

    def round(self, where, delay, faulty=False, rivals=False, fault=None, heal=None, disk=None):
        """Edits, dies, starts again and is judged."""
        self.where = where
        stop = threading.Event()
        for c in self.clients: c.acked, c.pending = [], None
        hands = [threading.Thread(target=c.work, args=(stop, faulty)) for c in self.clients]
        for h in hands: h.start()
        tracer = fault() if fault else None
        if disk and isinstance(delay, int): disk.off_after(delay, 10)
        else:
            try: self.child.wait(delay)
            except subprocess.TimeoutExpired: pass
        alone = self.child.poll() is not None
        # From here on nothing reaches the medium, and nothing that waits for it goes on.
        if disk: disk.off()
        self.child.send_signal(signal.SIGKILL)
        if disk: disk.dead()
        code = self.child.wait()
        note(rounds=1, killed=code == -signal.SIGKILL, ended_itself=alone and code != -signal.SIGKILL)
        if alone and code != -signal.SIGKILL and not faulty: anomaly(where, "the daemon ended by itself with %s: %s" % (code, self.tail()[-300:]))
        stop.set()
        for h in hands: h.join()
        if tracer: tracer.wait()
        if heal: heal()
        if not any(c.acked for c in self.clients): note(nothing_acknowledged=1)
        self.start(rivals)
        self.judge(where)

    def judge(self, where):
        revisions = {}
        log = self.agent.read("show.get")["log"]
        for c in self.clients:
            got = c.look()
            choices = [("kept", c.state)] + ([("durable", c.pending.after)] if c.pending else [])
            found = next((word for word, s in choices if fits(s, got)), None)
            if not found:
                anomaly(where, "%s: acknowledged %s%s, found %s" % (c.name, c.state, ", in flight %s" % c.pending.after if c.pending else "", got))
                found = "kept"
            for op in c.acked:
                word, d = c.retry(op, log)
                if word != OK or d != op.receipt: anomaly(where, "%s: %s was answered %s, and now %s %s" % (c.name, op.call, op.receipt, word, d))
                else: note(retried_the_same=1)
                old = revisions.setdefault(op.receipt["revision"], op)
                if old is not op: anomaly(where, "two edits have revision %s" % op.receipt["revision"])
            if c.look() != got: anomaly(where, "%s: a retry changed the show: %s, then %s" % (c.name, got, c.look()))
            after = c.state
            if c.pending:
                word, d = c.retry(c.pending, log)
                if word == OK:
                    after = c.pending.after
                    note(in_flight_was_durable=found == "durable", in_flight_sent_again=found != "durable")
                    if d["revision"] in revisions: anomaly(where, "two edits have revision %s" % d["revision"])
                    revisions[d["revision"]] = c.pending
                elif word == NO and d["code"] == "revision_conflict":
                    note(in_flight_was_lost=1)
                    if found == "durable": anomaly(where, "%s: applied, but its retry is refused: %s" % (c.name, d))
                else: anomaly(where, "%s: the retry of an open edit came to %s %s" % (c.name, word, d))
            now = c.look()
            if not fits(after, now): anomaly(where, "%s: after the retries %s, expected %s" % (c.name, now, after))
            self.numbers(where, now)
            if "module" in after:
                now["module"] = after["module"]
                self.asset(where, after["module"])
            c.state = now
        last = int(self.agent.read("show.get")["revision"])
        top = max([self.revision, *map(int, revisions)])
        if last != top: anomaly(where, "the show is at revision %d, the last receipt at %d" % (last, top))
        if revisions and min(map(int, revisions)) <= self.revision: anomaly(where, "revision %s was given before" % min(map(int, revisions)))
        self.revision = last

    def numbers(self, where, now):
        for kind in ("luts", "scenes"):
            for number, name in now.get(kind, []):
                if self.seen.setdefault((kind, number), name) != name: anomaly(where, "%s number %s was %s and is %s" % (kind, number, self.seen[kind, number], name))

    def asset(self, where, path):
        with open(path, "rb") as f: want = f.read()
        digest = hashlib.sha256(want).hexdigest()
        for folder, _, names in os.walk(self.bundle + "/assets"):
            for name in names:
                if digest in name:
                    with open(os.path.join(folder, name), "rb") as f:
                        if f.read() != want: anomaly(where, "module %s is damaged" % name)
                    return
        anomaly(where, "the bundle has no module %s" % digest[:12])

    def end(self):
        session = self.clients[1].process
        if session.poll() is not None: anomaly(self.where, "the MCP session ended with %s" % session.returncode)
        session.stdin.close()
        session.wait(20)
        self.child.kill()
        self.child.wait()


def http_client(port): return http.client.HTTPConnection("127.0.0.1", port, timeout=5)


# ------------------------------------------------------------------ modes

def guarded(body, *args):
    try: body(*args)
    except Exception as e:
        import traceback
        traceback.print_exc()
        anomaly("%s %s" % (body.__name__, args), "%s: %s" % (type(e).__name__, str(e)[:900]))


# For the control run of daemon_power.sh: a library that turns every flush of the daemon into nothing.
DAEMON_ENV = {"LD_PRELOAD": os.environ["FM_NO_FLUSH"]} if os.environ.get("FM_NO_FLUSH") else {}


def together(body, jobs):
    hands = [threading.Thread(target=guarded, args=(body, *job)) for job in jobs]
    for h in hands: h.start()
    for h in hands: h.join()


def crash_lane(number, rounds):
    pick = random.Random(number)
    lane = Lane("lane%d" % number)
    for r in range(rounds):
        lane.round("lane %d round %d" % (number, r), pick.choice([pick.uniform(0, 0.3), pick.uniform(0, 2.5)]), rivals=pick.random() < 0.2)
    lane.end()
    size = sum(os.path.getsize(os.path.join(d, n)) for d, _, names in os.walk(lane.bundle) for n in names)
    with lock: print("lane %d: %d rounds on one project, revision %d, %d bytes" % (number, rounds, lane.revision, size), flush=True)


def traced(lane, inject):
    """Breaks the running daemon's own system calls from the outside."""
    def begin():
        p = subprocess.Popen(["strace", "-f", "-qq", "-o", "/dev/null", "-e", "trace=" + inject.split(":")[0], "-e", "inject=" + inject,
                              "-p", str(lane.child.pid)], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        return p
    return begin


def call_lane(number, rounds):
    pick = random.Random(100 + number)
    lane = Lane("calls%d" % number)
    for r in range(rounds):
        name = pick.choice(["fsync", "renameat", "pwrite64", "write", "openat", "linkat"])
        when = pick.randrange(1, 40 if name in ("fsync", "renameat") else 120)
        if r % 2:
            lane.round("lane %d: killed at %s %d" % (number, name, when), 6, fault=traced(lane, "%s:signal=KILL:when=%d" % (name, when)))
        else:
            broken = pick.choice(["fsync:error=EIO", "renameat:error=EIO", "pwrite64:error=ENOSPC", "linkat:error=ENOSPC", "fdatasync:error=EIO"])
            often = pick.choice(["", "+"])
            lane.round("lane %d: %s when=%d%s" % (number, broken, when, often), 2.5, faulty=True, fault=traced(lane, "%s:when=%d%s" % (broken, when, often)))
    lane.end()


def full_lane(number, rounds):
    pick = random.Random(200 + number)
    disk = "%s/disk%d" % (WORK, number)
    os.mkdir(disk)
    subprocess.run(["mount", "-t", "tmpfs", "-o", "size=24m", "tmpfs", disk], check=True)
    try:
        lane = Lane("full%d" % number, disk)
        ballast = disk + "/ballast"
        def fill():
            time.sleep(pick.uniform(0.2, 1))
            room = os.statvfs(disk).f_bavail * 4096
            try:
                with open(ballast, "wb") as f: f.write(b"\0" * max(0, room - pick.randrange(0, 40) * 4096))
            except OSError: pass  # The daemon took some of the room meanwhile: the disk is full all the same.
        for r in range(rounds):
            lane.round("disk %d round %d" % (number, r), 2.5, faulty=True, fault=fill, heal=lambda: os.remove(ballast))
        lane.end()
    finally: subprocess.run(["umount", "-l", disk])


def recordings(lane, folder, started):
    """Every manifest is whole and names files that are there. `started`: a daemon has looked at them since the cut."""
    for name in sorted(os.listdir(folder)):
        if not (name.startswith("freemix-session-") and name.endswith(".json")): continue
        with open(folder + "/" + name, "rb") as f: text = f.read()
        try: session = json.loads(text)
        except ValueError:
            anomaly(lane.where, "torn recording manifest %s (%d bytes): %r" % (name, len(text), text[:80]))
            continue
        if session.get("schema") != 1 or not isinstance(session.get("files"), list): anomaly(lane.where, "manifest %s lacks its parts: %s" % (name, list(session)))
        note(manifests_read=1)
        if not started: continue
        for row in session["files"]:
            path = os.path.join(folder, row["file"])
            if row["state"] == "Recording" or not row.get("frames"): continue
            if path in lane.measured: continue
            if not os.path.exists(path):
                anomaly(lane.where, "manifest %s names %s, which is gone" % (name, row["file"]))
                continue
            probe = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", path], capture_output=True, text=True)
            there = int((re.findall(r"\d+", probe.stdout) or ["0"])[0])
            if there < row["frames"]: anomaly(lane.where, "%s has %d frames, its manifest says %d (%s)" % (row["file"], there, row["frames"], row["state"]))
            lane.measured.add(path)
            note(recordings_measured=1, frames_after_cuts=there)


def power_lane(number, rounds):
    import power_disk
    pick = random.Random(300 + number)
    disk = power_disk.Disk("%s/power%d" % (WORK, number))
    lane = None
    try:
        takes = disk.folder + "/rec"
        os.mkdir(takes)
        lane = Lane("dark%d" % number, disk.folder, ("--record-program", takes + "/show.mp4", "--record-bitrate-kbps", "1500"))
        lane.measured = set()
        for r in range(rounds):
            code, _, err = lane.clients[2].run("record", "start", "1", "--wait", "--timeout-ms", "20000")
            note(recorder_started=code == 0)
            if code and totals["recorder_started"] == 0 and r == 2: raise RuntimeError("the recorder does not start: %s" % err)
            lane.revision = int(lane.agent.read("show.get")["revision"])
            def back():
                disk.on(number * 10_000 + r)
                for name in ("project.json",):
                    with open(lane.bundle + "/" + name, "rb") as f: text = f.read()
                    try: json.loads(text)
                    except ValueError: anomaly(lane.where, "torn %s (%d bytes)" % (name, len(text)))
                recordings(lane, takes, False)
            lane.round("disk %d cut %d" % (number, r), pick.choice([pick.uniform(0, 0.3), pick.uniform(0.3, 3), pick.randrange(1, 12), pick.randrange(1, 300)]), faulty=True, heal=back, disk=disk)
            recordings(lane, takes, True)
            # The disk is small.
            for name in sorted(os.listdir(takes))[:-6]:
                if name.endswith(".mp4") and os.path.join(takes, name) in lane.measured and os.path.getsize(os.path.join(takes, name)) > 4 << 20: note(large_takes=1)
        lane.end()
        with lock: print("disk %d: revision %d, %s" % (number, lane.revision, disk), flush=True)
    finally:
        if lane and lane.child.poll() is None: lane.child.kill()
        disk.close()


def report(title):
    print("== %s" % title)
    print("   " + ", ".join("%s=%d" % (k, v) for k, v in totals.items()))
    if restarts: print("   ready again after: median %.2f s, worst %.2f s" % (sorted(restarts)[len(restarts) // 2], max(restarts)))
    print("   kills=%d anomalies=%d" % (totals["killed"], len(anomalies)), flush=True)
    kinds = collections.defaultdict(list)
    for a in anomalies: kinds[re.sub(r"[0-9a-f]{12,}|\d+", "#", a.split(": ", 1)[1])[:50]].append(a)
    for rows in list(kinds.values())[:12]: print("   %d like: %s" % (len(rows), rows[0][:1500]))


failed = False
if MODE == "crash":
    together(crash_lane, [(i, (KILLS + LANES - 1) // LANES) for i in range(1, LANES + 1)])
    report("killed at random moments")
elif MODE == "power":
    together(power_lane, [(int(i), (KILLS + LANES - 1) // LANES) for i in os.environ.get("FM_POWER_DISKS", "1 2 3 4").split()])
    report("power cut at random moments")
else:
    together(call_lane, [(i, KILLS // LANES) for i in range(1, LANES + 1)])
    report("killed at an exact system call, or with failing ones")
    failed = bool(anomalies)
    anomalies.clear()
    totals.clear()
    restarts.clear()
    together(full_lane, [(i, max(1, KILLS // 8)) for i in range(1, 3)])
    report("full disk")
sys.exit(1 if anomalies or failed else 0)
