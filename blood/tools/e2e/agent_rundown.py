"""The cases of agent_rundown.sh."""
import itertools, json, os, re, select, socket, stat, subprocess, sys, threading, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

check, WORK = rx.check, rx.WORK
GRANTS = ["switch", "audio"]
# Camera and seconds. Camera 102 is held until it can be heard.
CUES = [(cam, 1.5) for cam in (101, 103, 102, 101, 102, 103, 101, 102, 101, 103)]
QUIET = 4

LOOK = "const [show, inputs, mixer] = await Promise.all([tools.show.get({}), tools.inputs.list({ limit: 20 }), tools.mixer.get({})]); " \
       "return { program: show.program, inputs: inputs.items.map(i => i.id), muted: mixer.strips.filter(s => s.muted).map(s => s.input) };"

RUNDOWN = """
const cues = %s;
const first = await tools.show.get({});
// Others change the show too, so each change is made on what was read just before it.
async function change(space, name, args) {
  for (let turn = 0; turn < 20; turn++) {
    const s = await tools.show.get({});
    try {
      return await tools[space][name]({ ...args, project: first.project, log: first.log, revision: s.revision });
    } catch (e) {
      if (!e.message.startsWith('revision_conflict')) throw e;
    }
  }
  throw new Error('the show never stood still');
}
// A cut leaves the last camera on Preview, so it may be there already.
async function ready(input) {
  if ((await tools.show.get({})).preview !== input) await change('switcher', 'preview', { input });
}
const done = [];
let mine = null;
for (const [i, cue] of cues.entries()) {
  const now = await tools.show.get({});
  if (mine !== null && now.program !== mine) return { stopped: i, why: 'the operator took over', program: now.program, done };
  let input = cue.input;
  try {
    await ready(input);
  } catch (e) {
    console.log('cue ' + (i + 1) + ': ' + e.message);
    input = cue.spare;
    await ready(input);
  }
  await change('switcher', 'cut', {});
  mine = input;
  if (cue.heard) await wait_for({ read: 'mixer.meters', args: { input, listen_ms: 100 }, field: 'peak_millidb', above: -40000, timeoutMs: 60000 });
  await sleep(cue.hold);
  done.push(input);
}
return { stopped: null, done };
"""


def program():
    rows = []
    for i, (cam, hold) in enumerate(CUES):
        row = {"input": str(cam), "hold": round(hold * 1000)}
        if i == 1:
            row.update(input="999", spare=str(cam))
        if i == QUIET:
            row["heard"] = True
        rows.append(row)
    return RUNDOWN % json.dumps(rows)


def changes(show, cues):
    """How many changes the first `cues` cues make in this show."""
    air, ready, count = int(show["program"]), int(show["preview"]), 0
    for cam, _ in CUES[:cues]:
        count += 1 if ready == cam else 2
        air, ready = cam, air
    return count


class Link:
    """Stands between the MCP server and the daemon, and can cut the wire."""

    def __init__(self, port):
        self.port, self.pairs, self.armed, self.cuts = port, [], False, 0
        self.word, self.then = b'"idempotency_key"', None
        for at in itertools.count(20000 + os.getpid() % 9000):
            try:
                self.door = socket.create_server(("127.0.0.1", at))
                break
            except OSError:
                pass
        self.at = self.door.getsockname()[1]
        threading.Thread(target=self.serve, daemon=True).start()

    def serve(self):
        while True:
            near = self.door.accept()[0]
            try:
                far = socket.create_connection(("127.0.0.1", self.port))
            except OSError:
                near.close()
                continue
            self.pairs.append((near, far))
            threading.Thread(target=self.up, args=(near, far), daemon=True).start()
            threading.Thread(target=self.down, args=(near, far), daemon=True).start()

    def up(self, near, far):
        try:
            while data := near.recv(65536):
                # The change reaches the daemon, its receipt never comes back.
                last = self.armed and self.word in data
                if last:
                    self.armed = False
                    self.cuts += 1
                    if self.then:
                        self.then()
                    near.shutdown(socket.SHUT_RDWR)
                far.sendall(data)
                if last:
                    time.sleep(0.3)
                    break
        except OSError:
            pass
        self.close(near, far)

    def down(self, near, far):
        try:
            while data := far.recv(65536):
                near.sendall(data)
        except OSError:
            pass
        self.close(near, far)

    def close(self, *both):
        for s in both:
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def cut(self):
        self.cuts += 1
        for pair in self.pairs:
            self.close(*pair)
        self.pairs = []


class Agent:
    def __init__(self, home, port, project, grants=GRANTS, token=None):
        words = [w for g in grants for w in ("--grant", g)]
        env = {k: v for k, v in os.environ.items() if k != "XDG_STATE_HOME"}
        env.update(HOME=home, FREEMIX_CONTROL_TOKEN=token or rx.TOKEN)
        self.p = subprocess.Popen([rx.BIN + "/freemix-cli", "mcp", "--control", f"127.0.0.1:{port}", "--project", project, *words], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=open(WORK + "/agent.log", "a"), env=env)
        self.n, self.notes, self.kept = 0, [], b""
        self.hello = self.ask("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "judge", "version": "1"}})
        self.say({"method": "notifications/initialized"})

    def say(self, body):
        self.p.stdin.write(json.dumps(dict(jsonrpc="2.0", **body)).encode() + b"\n")
        self.p.stdin.flush()

    def line(self, seconds):
        end = time.time() + seconds
        while b"\n" not in self.kept:
            if not select.select([self.p.stdout], [], [], max(0, end - time.time()))[0]:
                return None
            data = os.read(self.p.stdout.fileno(), 65536)
            if not data:
                return None
            self.kept += data
        one, self.kept = self.kept.split(b"\n", 1)
        return json.loads(one)

    def answer(self, seconds=120):
        """The answer to the last request. Notes on the way are kept."""
        end = time.time() + seconds
        while (got := self.line(end - time.time())) is not None:
            if got.get("id") == self.n:
                return got["result"]
            self.notes.append(got)
        raise SystemExit("the agent's server does not answer: " + open(WORK + "/agent.log").read()[-800:])

    def ask(self, method, params):
        self.n += 1
        self.say({"id": self.n, "method": method, "params": params})
        return self.answer()

    def start(self, **args):
        self.n += 1
        self.say({"id": self.n, "method": "tools/call", "params": {"name": "execute", "arguments": args, "_meta": {"progressToken": "p"}}})

    def changes(self, count, seconds=60):
        """Until so many changes were told."""
        end = time.time() + seconds
        while sum("switcher." in n["params"]["message"] for n in self.notes) < count:
            got = self.line(end - time.time())
            if got is None or got.get("id") == self.n:
                raise SystemExit(f"change {count} did not come: {json.dumps(got)[:900]}")
            self.notes.append(got)

    def programs(self):
        return json.loads(self.ask("resources/read", {"uri": "freemix://programs"})["contents"][0]["text"])["programs"]

    def kill(self):
        self.p.kill()
        self.p.wait()


class Daemon(rx.Daemon):
    def launch(self):
        a = self.args
        if "--record-direct" in a:
            i = a.index("--record-direct")
            del a[i:i + 2]
        self.args = [x for x in a if x not in ("--record-program", "--record-on-start") and not x.endswith("/program.mp4")]
        self.args += ["--record-program", self.dir + "/out/program.mp4", "--record-on-start"]
        super().launch()

    def one(self, method, grant=None, **args):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.TOKEN)
        more = ["--project", args["project"], "--grant", grant] if grant else []
        r = subprocess.run([rx.BIN + "/freemix-cli", "agent", "call", method, "-", "--control", f"127.0.0.1:{self.control}", *more],
                           input=json.dumps(args), capture_output=True, text=True, env=env, timeout=30)
        if r.returncode:
            raise SystemExit(f"{method}: {r.stderr[-600:]}")
        return json.loads(r.stdout)

    def by_hand(self, method, grant, **args):
        s = self.one("show.get")
        return self.one(method, grant, project=s["project"], log=s["log"], revision=s["revision"], retryKey=f"hand.{s['revision']}", **args)

    def mute(self, muted):
        self.by_hand("mixer.mute", "audio", input=str(CUES[QUIET][0]), muted=muted)


def finished(name, got, cues=len(CUES)):
    data = got["structuredContent"]
    good = not got["isError"] and data["result"].get("stopped") is None and data["result"]["done"] == [str(c) for c, _ in CUES][:cues]
    check(f"{name}: the program says that its ten cues ran", good, "" if good else json.dumps(data)[:1500])
    if not good:
        raise SystemExit(1)
    return data


def receipts(d):
    return set(re.findall(r'"idempotency_key":"([^"]+)"', open(d.bundle + "/journal/journal.log", errors="replace").read()))


def look(d):
    return {**d.one("show.get"), "receipts": len(receipts(d))}


def books(name, d, before, data, hand):
    """Every change that the program tells is in the journal, and the show made no other one."""
    wanted = changes(before, len(CUES))
    after = d.one("show.get")
    keys = [r["retryKey"] for r in data["completed"]]
    check(f"{name}: {wanted} changes, each with its own key", len(keys) == wanted and len(set(keys)) == len(keys), len(keys))
    moved = int(after["revision"]) - int(before["revision"]) - hand
    check(f"{name}: the show made exactly these", moved == len(keys), f"{moved} revisions for {len(keys)} changes")
    # The daemon rewrites an agent's key for its session, so the journal is asked for the number of them.
    fresh = len(receipts(d)) - before["receipts"] - hand
    check(f"{name}: the journal has a receipt for each and no other", fresh == len(keys), f"{fresh} receipts")


def quiet_cue(name, d, a, count):
    """The cue that waits for a sound does not pass before there is one."""
    a.changes(count)
    time.sleep(3.5)
    still = d.one("show.get")["program"]
    d.mute(False)
    check(f"{name}: cue {QUIET + 1} stays until its microphone is heard", still == str(CUES[QUIET][0]), still)


def kept_file(home):
    folder = home + "/.local/state/freemix/programs"
    files = [f for f in os.listdir(folder) if f.endswith(".state")]
    modes = {stat.S_IMODE(os.stat(f"{folder}/{f}").st_mode) for f in files} | {stat.S_IMODE(os.stat(folder).st_mode)}
    check("the kept program is only for its owner", files and modes == {0o600, 0o700}, [oct(m) for m in modes])
    raw = b"".join(open(f"{folder}/{f}", "rb").read() for f in files)
    check("no token is in it", rx.TOKEN.encode() not in raw and rx.OPERATOR.encode() not in raw, f"{len(raw)} bytes")


def plain(d, home, project):
    """A model that has only seen tools/list: one call to look, one to run."""
    d.mute(True)
    before = look(d)
    a = Agent(home, d.control, project)
    seen = a.ask("tools/call", {"name": "execute", "arguments": {"code": LOOK}})["structuredContent"]["result"]
    check("the first call reads show, inputs and mixer side by side", {"101", "102", "103"} <= set(seen["inputs"]) and seen["muted"] == ["102"], json.dumps(seen))
    a.start(code=program())
    quiet_cue("two calls", d, a, changes(before, QUIET + 1))
    data = finished("two calls", a.answer())
    check("two calls: it recovered from the input that is not there", any("cue 2:" in line for line in data["logs"]) and len(data["refused"]) >= 1, data["logs"])
    books("two calls", d, before, data, 1)
    kept_file(home)
    a.p.stdin.close()
    check("the agent's server ends with its client", a.p.wait(20) == 0)


def strange(d, home, port, project, run):
    """Another key of the same user finds the program and may not go on with it."""
    time.sleep(0.5)
    revision = d.one("show.get")["revision"]
    a = Agent(home, port, project, token=rx.OPERATOR)
    states = {p["run"]: p["state"] for p in a.programs()}
    got = a.ask("tools/call", {"name": "execute", "arguments": {"resume": run}})["structuredContent"]
    a.kill()
    check("another key: the list says that the program is not its own", states.get(run) == "other_key" and run not in a.hello["instructions"], json.dumps(states))
    check("another key: it ends in words and names the change under way", got.get("code") == "outcome_unknown" and got.get("reason") == "other_key"
          and [p["outcome"] for p in got.get("pending", [])] == ["unknown"] and got["pending"][0]["retryKey"].startswith(run), json.dumps(got)[:400])
    check("another key: nothing was sent", d.one("show.get")["revision"] == revision)


def broken(d, home, project):
    """The same program. Its server is killed four times and its link cut three times."""
    d.mute(True)
    before = look(d)
    link = Link(d.control)
    a = Agent(home, link.at, project)
    a.start(code=program())
    run, told = None, 0
    # Changes that were told when it dies, and how long after.
    for step, (count, after) in enumerate([(2, 0.0), (5, 0.003), (changes(before, 4), 0.7), (None, 0), (changes(before, 7), 0.01)]):
        if count is None:
            quiet_cue("cut short", d, a, changes(before, QUIET + 1) - told)
            link.armed = True
            continue
        a.changes(count - told)
        time.sleep(after)
        a.kill()
        a = Agent(home, link.at, project)
        open_runs = [p for p in a.programs() if p["state"] == "unfinished"]
        if not check(f"cut short: after kill {step + 1} the program is there to resume", len(open_runs) == 1 and (run or open_runs[0]["run"]) == open_runs[0]["run"]
                     and open_runs[0]["run"] in a.hello["instructions"], json.dumps(open_runs)):
            raise SystemExit(1)
        run, told = open_runs[0]["run"], int(open_runs[0]["completed"])
        if step == 0:
            strange(d, home, link.at, project, run)
        a.start(resume=run)
        if step == 1:
            link.armed = True
    a.changes(changes(before, 9) - told)
    link.cut()
    other = Agent(home, link.at, project)
    busy = other.ask("tools/call", {"name": "execute", "arguments": {"resume": run}})
    check("cut short: nobody else can run it meanwhile", busy["isError"] and busy["structuredContent"]["code"] == "run_busy", json.dumps(busy["structuredContent"])[:300])
    data = finished("cut short", a.answer())
    check("cut short: the link was cut after two changes were sent, and once at rest", link.cuts == 3, link.cuts)
    books("cut short", d, before, data, 1)
    a.kill()
    revision = d.one("show.get")["revision"]
    again = other.ask("tools/call", {"name": "execute", "arguments": {"resume": run}})
    check("cut short: its answer can be fetched again, and changes nothing", again["structuredContent"] == data and d.one("show.get")["revision"] == revision)
    lost = other.ask("tools/call", {"name": "execute", "arguments": {"resume": "run-1"}})["structuredContent"]
    check("an unknown run is refused with those there are", lost["code"] == "run_unknown" and run in lost["message"], lost["message"])
    other.kill()


ALERT = """const s = await tools.show.get({}); const r = await tools.alerts.rules({});
try {
  await tools.alerts.rule_set({ project: s.project, log: s.log, version: r.version, rule: 'memory_high', enabled: true, severity: 'warning',
                                trigger_milli: 900, clear_milli: 700, hold_ms: 0 });
} catch (e) { return 'told: ' + e.message }
return 'set';"""


def window(d, home, project):
    """The server dies while a change of a desk is under way. The desk keeps 32 receipts of each caller."""
    def limit():
        return next(r["trigger_milli"] for r in d.one("alerts.rules")["rules"] if r["rule"] == "memory_high")

    for others, known in ((31, True), (32, False)):
        name = f"receipt window, {others} others"
        link = Link(d.control)
        a = Agent(home, link.at, project, ["station"])
        gone = threading.Event()
        link.word, link.then, link.armed = b'"retry_key"', lambda: (a.kill(), gone.set()), True
        a.start(code=ALERT)
        if not check(f"{name}: the server died with the change on its way", gone.wait(30)):
            raise SystemExit(1)
        end = time.time() + 10
        while limit() != 900 and time.time() < end:
            time.sleep(0.1)
        check(f"{name}: the desk made it", limit() == 900)
        log = d.one("show.get")["log"]
        for i in range(others):
            d.one("alerts.rule_set", "station", project=project, log=log, version=d.one("alerts.rules")["version"], retryKey=f"other.{others}.{i}",
                  rule="memory_high", enabled=True, severity="warning", trigger_milli=750 + i, clear_milli=700, hold_ms=0)
        a = Agent(home, d.control, project, ["station"])
        run = next(p["run"] for p in a.programs() if p["state"] == "unfinished")
        got = a.ask("tools/call", {"name": "execute", "arguments": {"resume": run}})["structuredContent"]
        if known:
            check(f"{name}: the program learns that it was made", got.get("result") == "set", json.dumps(got)[:500])
        else:
            check(f"{name}: the program ends with an unknown change", got.get("code") == "outcome_unknown" and got.get("reason") == "receipt_gone"
                  and [(p["path"], p["outcome"]) for p in got.get("pending", [])] == [("alerts.rule_set", "unknown")], json.dumps(got)[:500])
        check(f"{name}: nothing was made again", limit() == 750 + others - 1, limit())
        a.kill()


CUT = "const s = await tools.show.get({}); await tools.switcher.cut({ project: s.project, log: s.log, revision: s.revision });"
# (what it is, program, codes that it may end with)
HOSTILE = [
    ("an endless loop", "for (;;) {}", ("code_limit",)),
    ("a loop that catches everything", "for (;;) { try { for (;;) {} } catch {} }", ("code_limit",)),
    ("a list without an end", "const a = []; for (;;) a.push('x'.repeat(1000) + a.length)", ("code_limit",)),
    ("too many calls", "for (;;) await tools.show.get({})", ("code_limit",)),
    ("recursion without an end", "const f = n => f(n + 1) + 1; f(0)", ("code_limit", "code_stopped", "code_failed")),
    ("a file", "return require('fs').readFileSync('/etc/passwd', 'utf8')", ("invalid_code", "code_failed", "code_stopped")),
    ("a process", "return require('node:child_process').execSync('id')", ("invalid_code", "code_failed", "code_stopped")),
    ("the environment", "return process.env.FREEMIX_CONTROL_TOKEN", ("invalid_code", "code_failed", "code_stopped")),
    ("the network", "return await fetch('http://127.0.0.1')", ("invalid_code", "code_failed", "code_stopped")),
    ("a constructor's way out", "return tools.show.get.constructor('return process')()", ("invalid_code", "code_failed", "code_stopped", "unknown_method")),
    ("a grant it was not given", "const s = await tools.show.get({}); await tools.inputs.rename({ input: '101', name: 'X', project: s.project, log: s.log, revision: s.revision })", ("grant_required",)),
    ("the same through a computed name", "const s = await tools.show.get({}); const m = 'ren' + 'ame'; await tools.inputs[m]({ input: '101', name: 'X', project: s.project, log: s.log, revision: s.revision })", ("grant_required",)),
]


def refusals(d, home, project):
    """Every one ends with a code, changes nothing and leaves the same server and the show at work."""
    a = Agent(home, d.control, project)
    before = look(d)
    for name, code, codes in HOSTILE:
        began = time.time()
        got = a.ask("tools/call", {"name": "execute", "arguments": {"code": code}})
        data = got["structuredContent"]
        check(f"refused: {name}", got["isError"] and data["code"] in codes and data["completed"] == [] and rx.TOKEN not in json.dumps(got), f"{data.get('code')}: {str(data.get('message'))[:120]} ({time.time() - began:.1f} s)")
    after = look(d)
    check("refused: the show made no change", after["revision"] == before["revision"] and after["receipts"] == before["receipts"] and after["program"] == before["program"])
    good = a.ask("tools/call", {"name": "execute", "arguments": {"code": "return (await tools.show.get({})).program"}})
    check("refused: the same server still answers, from the show", good["structuredContent"].get("result") == after["program"], json.dumps(good["structuredContent"])[:200])
    a.kill()
    viewer = Agent(home, d.control, project, [])
    got = viewer.ask("tools/call", {"name": "execute", "arguments": {"code": CUT}})["structuredContent"]
    check("refused: a cut by an agent that may only look", got["code"] == "grant_required" and look(d)["revision"] == before["revision"], got["message"])
    viewer.kill()


def takeover(d, home, project):
    """The operator cuts to another camera during cue 3. The program touches nothing after that."""
    before = d.one("show.get")
    a = Agent(home, d.control, project)
    a.start(code=program())
    a.changes(changes(before, 3))
    time.sleep(0.4)
    if d.one("show.get")["preview"] != "103":
        d.by_hand("switcher.preview", "switch", input="103")
    d.by_hand("switcher.cut", "switch")
    revision = d.one("show.get")["revision"]
    got = a.answer()["structuredContent"]
    out = got.get("result") or {}
    check("the operator takes over: the program stops and says so", out.get("stopped") == 3 and out.get("program") == "103", json.dumps(got)[:900])
    time.sleep(2)
    now = d.one("show.get")
    check("the operator takes over: nothing moves after that", now["revision"] == revision and now["program"] == "103", now["revision"])
    a.kill()


def judge(path, wanted):
    """The recorded Program shows each cue once, in order, for its time."""
    runs = [(cam, len(list(rows))) for cam, rows in itertools.groupby(p[0] for p in rx.pictures(path) if p)]
    short = [r for r in runs if r[1] < 3]
    runs = [r for r in runs if r[1] >= 3]
    shots = [cam for cam, _ in wanted]
    got = [c for c, _ in runs]
    check("the recorded Program shows every cue once and in order", got == shots and not short, f"{got} for {shots}, flashes {short}")
    if got == shots:
        slow = [(i + 1, cam, n) for i, ((cam, n), (_, hold)) in enumerate(zip(runs, wanted)) if n < hold * rx.FPS - 3]
        check("and none for less than its time", not slow, slow or " ".join(str(n) for _, n in runs))


def main():
    os.makedirs(WORK + "/music", exist_ok=True)
    home = WORK + "/agent-home"
    os.makedirs(home, mode=0o700)
    mtx = server(WORK, rx.CONFIG)
    cams, d = [], None
    try:
        cams = [rx.Camera(c) for c in rx.CAMS]
        time.sleep(3)
        d = Daemon("show")
        end = time.time() + 40
        while any(i["offline"] or i["preparing"] for i in d.one("inputs.list", limit=20)["items"] if i["id"] in ("101", "102", "103")):
            if time.time() > end:
                raise SystemExit("the cameras do not come")
            time.sleep(0.5)
        project = d.one("show.get")["project"]
        plain(d, home, project)
        broken(d, home, project)
        refusals(d, home, project)
        window(d, home, project)
        takeover(d, home, project)
        check("the daemon ends in order", d.stop() == 0)
        judge(whole_film(d.dir + "/out/program.mp4"), CUES + CUES + CUES[:2] + [(102, 0.3), (103, 1.5)])
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    sys.exit(1 if rx.FAILED else 0)


main()
