"""WebAssembly scripts on the real freemixd, driven only through freemix-cli and HTTP. Run by wasm_daemon.sh.

Only what is right or wrong at any speed: how long a frame takes is judged by wasm_load.py, alone on a machine."""
import base64, glob, hashlib, json, os, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.request
from web_daemon import Daemon
from web_cdp import BIN, WORK, Failed, free_port

MODULES = os.environ["FM_MODULES"]
TITLE, CUTTER, BOMB, LAPS, SPIN = 11, 12, 13, 15, 21      # script numbers; wasm_load.py uses SPIN and the seven after it


ENDS = "done", "failed", "stopped"


def ended(log):
    """Whether the log, as log_of gives it, says how the last run in it ended."""
    last = max((i for i, (kind, _) in enumerate(log) if kind == "started"), default=0)
    return any(kind in ENDS for kind, _ in log[last:])


def passed(text): print("PASS " + text, flush=True)


def expect(good, text):
    if not good: raise Failed(text)


def module(name): return os.path.join(MODULES, name + ".wasm")


def digest(name): return hashlib.sha256(open(module(name), "rb").read()).hexdigest()


class Show(Daemon):
    def make_title(self): pass

    def script_once(self, *words, key="admin", fails=False):
        """One freemix-cli process. A failure gives its exit code and message. With `fails` None: True, or why not."""
        done = subprocess.run([os.path.join(BIN, "freemix-cli"), "remote", "127.0.0.1:%d" % self.control, *words], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=30, env=self.env(FREEMIX_CONTROL_TOKEN=self.keys[key]))
        if fails is None: return done.returncode == 0 or done.stderr.strip()
        expect((done.returncode != 0) == fails, "%s: exit %d: %s %s" % (" ".join(words), done.returncode, done.stdout[-500:], done.stderr[-500:]))
        return done.stderr if fails else done.stdout

    def script(self, *words, **more):
        """Repeats a command that was not applied because another client or run changed the show first."""
        for _ in range(20):
            try: return self.script_once(*words, **more)
            except Failed as why:
                if "the show changed first" not in str(why): raise
                self.raced = getattr(self, "raced", 0) + 1
        raise Failed("the show changed first, 20 times: %s" % " ".join(words))

    def asked(self, *words, **more):
        """The answer of a desk, without the name of its kind."""
        page = json.loads(self.script(*words, "--json", **more))
        return next(iter(page["reply"].values())) if isinstance(page.get("reply"), dict) else page

    def log_of(self, script):
        rows, after = [], 0
        while True:
            page = self.asked("script", "log", str(script), "after:%d" % after)["log"]
            rows += page["lines"]
            if not page["more"]: return [(r["kind"], r["text"]) for r in rows]
            after = page["lines"][-1]["line"]

    def ended_log(self, script, seconds=40):
        """The log of a script once it says how the last run ended. The state is there at once, that line only when
        the disk has the end: whoever judges how a run ended reads the log with this."""
        end = time.monotonic() + seconds
        while not ended(log := self.log_of(script)):
            expect(time.monotonic() < end, "in %d s the log of script %s does not say how its run ended: %s" % (seconds, script, log[-5:]))
            time.sleep(0.05)
        return log

    def row(self, script):
        for row in self.asked("scripts")["rows"]:
            if row["script"] == script: return row
        raise Failed("no script %d" % script)

    def run_state(self, script): return tag(self.row(script)["run"])

    def until(self, what, good, seconds=20):
        end = time.monotonic() + seconds
        while not good():
            expect(time.monotonic() < end, "not in %d s: %s" % (seconds, what))
            time.sleep(0.05)

    def stats(self):
        end = time.monotonic() + 15
        while True:
            try: page = self.asked("stats"); break
            except Failed as why:
                # The first figures take a moment after the start.
                if "not measured yet" not in str(why) or time.monotonic() > end: raise
                time.sleep(0.2)
        return {row["metric"]: row.get("value") for row in page["rows"] if row["metric"].startswith("show.")}

    def stop(self, how=signal.SIGTERM):
        """The seconds it took. A daemon that hangs is killed and fails the run."""
        began = time.monotonic()
        self.child.send_signal(how)
        try: code = self.child.wait(30)
        except subprocess.TimeoutExpired:
            self.child.kill()
            raise Failed("the daemon did not stop within 30 s of signal %d" % how)
        expect(code == 0, "the daemon exits 0 after signal %d (got %d)" % (how, code))
        return time.monotonic() - began


class Session:
    """A control session by hand, which can write what no client of ours would."""
    def __init__(self, show, token, role="Operator", level=1):
        self.link = socket.create_connection(("127.0.0.1", show.control), 10)
        self.link.settimeout(10)
        self.text = self.link.makefile("rw", encoding="utf-8", newline="\n")
        self.batches, self.results = [], []
        self.text.write("Bearer " + token + "\n")
        hello = {"protocol": VERSION, "build": "e2e", "client_type": "Cli", "desired_role": role, "resume_cursor": None}
        # An agent's program says which grant rules it applies. A person's never does.
        self.say("Handshake", dict(hello, grants_level=level) if level and token.startswith("fmagent1_") else hello)
        self.read(lambda: self.snapshot)

    snapshot = False

    def say(self, kind, body):
        self.text.write(json.dumps({"Client": {"0": {kind: {"0": body}}}}, separators=(",", ":")) + "\n")
        self.text.flush()

    def read(self, done):
        end = time.monotonic() + 10
        while not done():
            line = self.text.readline()
            expect(line and time.monotonic() < end, "a session ended: %s" % line[:300])
            if line.startswith('{"kind":"command_result"'): self.results.append(json.loads(line)["result"])
            if "HandshakeResponse" in line[:60]: expect('"Rejected"' not in line, "a session was refused: " + line[:900])
            if "DurableEventBatch" in line[:60]: self.batches.append(json.loads(line))
            if "Snapshot" in line[:60]: self.snapshot = True
            expect(not line.startswith('{"Server":{"0":{"Error"'), "the daemon refused a line: " + line[:400])

    def cut(self, name, **claims): return self.order(name, "Cut", **claims)

    def order(self, name, payload, **claims):
        """The revision that the command made. `claims` go into it as they are."""
        self.batches, count = [], len(self.results)
        self.say("Command", dict({"protocol": VERSION, "id": name, "idempotency_key": name, "expected_revision": None, "deadline_ms": None, "payload": payload}, **claims))
        self.read(lambda: len(self.results) > count)
        expect("Accepted" in self.results[-1], "%s: %s" % (payload, self.results[-1]))
        return self.results[-1]["Accepted"]["revision"]

    def named(self, revision):
        """Who the event of that revision names."""
        found = []
        def look():
            for row in self.batches:
                text = json.dumps(row)
                if '"revision": %d' % revision in text: found.append(re.findall(r'"actor": "([\w:]+)"', text))
            return found
        self.read(look)
        return found[0]

    def close(self): self.link.close()


VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), open("pkgs/protocol/version.blood").read()).group(1)) for k in ("major", "minor")}


def journal_names(show, name):
    """Under whom the journal keeps the command with this key of a client."""
    text = open(show.bundle + "/journal/journal.log", errors="replace").read()
    return sorted(set(re.findall(r"\b(peer|agent)-1-%s" % hashlib.sha256(name.encode()).hexdigest(), text)))


def actors(show):
    """Who acted follows from the key alone, whatever a client writes."""
    key = show.cli("agent", "key", key="operator").strip()
    expect(key.startswith("fmagent1_") and show.keys["operator"] not in key, "the agent key: %s" % key[:12])
    show.keys["agent"] = key
    watch, person, agent = (Session(show, k) for k in (show.keys["viewer"], show.keys["operator"], key))
    claim = "0a" * 32
    for session, name, claims, truth in ((person, "agent-1-" + claim, {"actor": "agent", "principal_id": (1 << 51) | 1}, "person"), (agent, "peer-1-" + claim, {"actor": "person", "principal_id": 1}, "agent")):
        at = session.cut(name, **claims)
        for client in (session, watch): expect(client.named(at) == [truth], "the event of %s names %s" % (truth, client.batches[-1:]))
        expect(session.cut(name) == at, "a retry was applied again")
        expect(journal_names(show, name) == [{"person": "peer", "agent": "agent"}[truth]], "the journal of %s: %s" % (truth, journal_names(show, name)))
    # A program that does not apply the grant rules of this daemon is told so, and gets no session.
    try: Session(show, key, level=0); raise AssertionError
    except Failed as why: expect("agent_outdated" in str(why) and "update it" in str(why), "an old agent program: %s" % why)
    # The same key of a client is another command for another principal.
    first = agent.cut("shared")
    second = person.cut("shared")
    expect(second == first + 1 and journal_names(show, "shared") == ["agent", "peer"], "a person got the receipt of an agent")
    for session in (watch, person, agent): session.close()
    show.stop()
    show.start()
    agent = Session(show, key)
    expect(agent.cut("peer-1-" + claim) < second + 1 and journal_names(show, "peer-1-" + claim) == ["agent"], "after the restart the agent's command has another actor")
    expect(show.status()["revision"] >= second, "a revision was lost")
    agent.close()
    # The agent's own client gets the same key from it, and Admin stays with its token.
    show.agent("show.get", {}, key="agent")
    try: show.script_once("script", "run", str(TITLE), "--as-admin", key="agent"); raise AssertionError
    except Failed: pass
    passed("events, receipts and journal name the holder of the token a person and the holder of its agent key an agent, whatever they claim, over retries and a restart")


def osc(name, token, request, revision):
    pad = lambda b: b + b"\0" * (4 - len(b) % 4)
    return pad(b"/freemix/user/" + name.encode()) + pad(b",ssss") + b"".join(pad(x.encode()) for x in (token, request, str(revision), "-"))


def automation(show):
    """What a panel, a message or a script did names that, though it has the operator's own token."""
    watch = Session(show, show.keys["viewer"])
    editor = Session(show, show.keys["admin"], "Admin")
    take = {"Take": {"input": None, "effect": "Cut", "duration_frames": 0}}
    editor.order("save-osc", {"Shortcut": {"operation": {"Create": {"shortcut": 1, "spec": {"name": "Panel", "enabled": True, "key": None, "osc": "panel", "action": {"Actions": {"0": [take]}}}}}}})
    seen = {}
    def vmix(key):
        ask = urllib.request.Request("http://127.0.0.1:%d/api/?Function=Cut" % show.vmix, headers={"Authorization": "Bearer " + key})
        expect(urllib.request.urlopen(ask, timeout=10).status == 200, "vMix refused a cut")
    def message(key):
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s: s.sendto(osc("panel", key, "osc-1", show.status()["revision"]), ("127.0.0.1", show.osc))
    for what, act, key in (("automation:vmix", vmix, "operator"), ("automation:vmix", vmix, "agent"), ("automation:osc", message, "operator")):
        at = show.status()["revision"] + 1
        act(show.keys[key])
        show.until("%s made a revision" % what, lambda: show.status()["revision"] >= at)
        expect(watch.named(at) == [what], "revision %d names %s and not %s" % (at, watch.named(at), what))
        seen[what] = at
    at = show.status()["revision"] + 1
    show.script("script", "run", str(CUTTER))
    mine = "automation:script:%d" % CUTTER
    show.until("the script cuts", lambda: show.status()["revision"] >= at + 3)
    show.script("script", "stop", str(CUTTER))
    expect(watch.named(at) == ["person"] and watch.named(at + 2) == [mine], "a script's start and its cut name %s and %s" % (watch.named(at), watch.named(at + 2)))
    journal = open(show.bundle + "/journal/journal.log", errors="replace").read()
    for word in ("automation:vmix-1-", "automation:vmix-%d-" % ((1 << 51) | 1), "automation:osc-1-", mine + "-"):
        expect(word in journal, "the journal has no %s" % word)
    watch.close(); editor.close()
    # The token of a paired browser is a person's: an agent gets a plain answer.
    show.keys["nobody"] = secrets.token_urlsafe(32)
    try: show.agent("show.get", {}, key="nobody"); raise AssertionError
    except Failed as why: expect("token_refused" in str(why) and "paired browser" in str(why), "an unknown token: %s" % why)
    passed("events and journal name vMix, OSC and a script as automation, with a person's token or an agent's key; a token without an agent key is refused with the reason")


def from_catalogue(show):
    """Writes a module from nothing but what the catalogue says, as somebody without a compiler does, and runs it."""
    found = json.loads(show.cli("agent", "search", "scripts.put", "--all", "--schema", "--limit", "20"))
    entry = next(m for m in found["items"] if m["path"] == "scripts.put")
    schema = entry["schema"]["input"]
    about, example = schema["properties"]["wat"]["description"], schema["examples"][0]
    # "(INPUT, i64, TEXT): title_text[edit]; ..." gives the type of each host function.
    types = {}
    for shape, answer, names in re.findall(r"\(([^()]*)\)( \(result i(?:32|64)\))?: ([a-z_\[\] ]+)", about.split(". Limits")[0]):
        words = [w for part in shape.split(", ") if part for w in (["i64"] if part == "i64" else ["i32", "i32"])]
        for name in names.split(): types[name.split("[")[0]] = (" (param %s)" % " ".join(words) if words else "") + answer
    expect({"title_text", "program_input", "log"} <= set(types), "the catalogue gives no types for these functions: %s" % about)
    expect(types.get("mix_program_id") == " (param i64) (result i64)" and types.get("overlay_input") == " (param i64) (result i32)",
           "the module's state reads have the wrong types: %s" % about)
    space = re.search(r'\(import "(\w+)"', about).group(1)
    use = lambda *names: "".join('  (import "%s" "%s" (func $%s%s))\n' % (space, n, n, types[n]) for n in names)
    says = "On air: input "
    wat = "(module\n" + use("title_text", "program_input", "log") + """  (memory 1)
  (data (i32.const 0) "%s")
  (func (export "run")
    (i32.store8 (i32.const %d) (i32.add (i32.const 48) (call $program_input)))
    (call $title_text (i32.const %d) (i32.const 0) (i64.const 1) (i32.const 0) (i32.const %d))
    (call $log (i32.const 0) (i32.const %d))))
""" % (says, len(says), 5, len(says) + 1, len(says) + 1)
    def put(script, name, text):
        now = show.agent("show.get", {})
        args = {"project": now["project"], "log": now["log"], "revision": now["revision"], "retryKey": "wat-%d-%s" % (script, digest_of(text)[:8]), "script": str(script), "name": name, "wat": text}
        return show.cli("agent", "call", "scripts.put", json.dumps(args), "--control", "127.0.0.1:%d" % show.control, "--project", now["project"], "--grant", "edit")
    title = lambda: show.cli("agent", "call", "titles.get", '{"title":"5"}', "--control", "127.0.0.1:%d" % show.control, "--grant", "graphics-read")
    at = show.status()["revision"]
    try: put(30, "Tally", wat.replace("i32.add", "i32.plus")); raise AssertionError
    except Failed as why: expect("invalid_module" in str(why) and "line 8, column 33" in str(why), "a mistake in the text: %s" % why)
    expect(show.status()["revision"] == at, "a mistake changed the show")
    put(30, "Tally", wat)
    show.script("script", "run", "30", "--as-admin")
    want = says + str(show.status()["realized_program"])
    show.until("the title reads " + want, lambda: want in title())
    show.until("the log of the module", lambda: ("said", want) in show.log_of(30))
    # The example of the catalogue as it stands, but for the title it writes.
    put(31, example["name"], example["wat"].replace("(call $title_text (i32.const 2)", "(call $title_text (i32.const 5)"))
    show.script("script", "run", "31", "--as-admin")
    show.until("the countdown", lambda: "Live in 1" in title(), 30)
    show.until("the countdown ends", lambda: show.run_state(31) == "idle")
    # Both ways back give the module that is stored, and the command line takes it again.
    back = json.loads(show.cli("agent", "call", "scripts.wat", '{"script":"30"}', "--control", "127.0.0.1:%d" % show.control, "--grant", "graphics-read"))
    text = show.script("script", "wat", "30")
    expect(back["wat"] == text and back["sha256"] == show.row(30)["module"]["sha256"], "the two ways to read a module differ")
    path = os.path.join(WORK, "back.wat")
    open(path, "w").write(text)
    show.script("script", "create", "--wat", path, "32", "Again")
    expect(show.row(32)["module"]["sha256"] == back["sha256"], "the printed text makes another module")
    open(path, "w").write(text.replace("(module", "(modul", 1))
    said = show.script("script", "edit", "32", "--wat", path, fails=True)
    expect("line 1, column 2" in said, "the command line does not point at the mistake: " + said)
    passed("from the catalogue alone a module was written in text and showed \"%s\" on the title; the catalogue's example counts down; a mistake is refused with its line and column; the text read back is the same module" % want)


def digest_of(text): return hashlib.sha256(text.encode()).hexdigest()


def tag(value): return (value if isinstance(value, str) else next(iter(value))).lower()


class Watcher(threading.Thread):
    """The second client: it only reads the show, about 50 times a second."""
    def __init__(self, show):
        super().__init__(daemon=True)
        self.show, self.seen, self.slowest, self.over = show, [], 0.0, False
        self.start()

    def run(self):
        while not self.over:
            at = time.monotonic()
            now = self.show.status()
            self.slowest = max(self.slowest, time.monotonic() - at)
            if not self.seen or self.seen[-1][1:] != (now["realized_program"], now["revision"]): self.seen.append((at, now["realized_program"], now["revision"]))
            time.sleep(0.02)

    def end(self):
        self.over = True
        self.join(10)
        return self.seen


def pace(show, seconds):
    """The worst figures of the daemon's sliding window of 256 frames."""
    out, end = {}, time.monotonic() + seconds
    while time.monotonic() < end:
        for name, value in show.stats().items():
            if value is not None: out[name] = max(out.get(name, 0), value)
        time.sleep(0.5)
    return out


def figures(p): return "work p50 %.2f p99 %.2f worst %.2f of %.2f ms, late %d, skipped %d, longest gap %.1f ms" % (*(p["show." + k] / 1000 for k in ("work_p50", "work_p99", "work_max", "budget")), p["show.late"], p["show.skipped"], p["show.gap_max"] / 1000)


def main():
    ports = free_port(), free_port()
    show = Show("wasm", media=("--sim", "--vmix-http-listen", "127.0.0.1:%d" % ports[0], "--osc-listen", "127.0.0.1:%d" % ports[1]))
    show.vmix, show.osc = ports
    Daemon.make_title(show)

    # Rights.
    before = show.status()["revision"]
    said = show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", key="operator", fails=True)
    said += show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", fails=True)
    expect("switch" in said, "the refusal names the right that is missing: " + said)
    expect(show.status()["revision"] == before and show.asked("scripts")["rows"] == [], "a refused module changes the show")
    passed("an Operator cannot upload a module, and a Graphics session cannot save one that switches")

    # Compare the C imports with the live switcher, including a suspended run.
    before = show.status()["realized_program"]
    show.script("script", "create", "--wasm", module("state"), "16", "State", "--as-admin")
    show.script("script", "run", "16")
    log = show.ended_log(16)
    expect(("said", "buses restored") in log and log[-1][0] == "done" and show.status()["realized_program"] == before,
           "the state module could not restore the buses: %s" % log)
    passed("a module read Program, Preview, a numbered mix and channel 8 and cut by an ID kept over a wait")

    # A title from text that the module computed, seen by another client.
    show.script("script", "create", "--wasm", module("title"), str(TITLE), "Lap time")
    expect(os.path.exists(module("title")) and any(digest("title") in p for p in glob.glob(show.bundle + "/**", recursive=True)), "the bundle has no file named by the module's digest")
    manifest = open(show.bundle + "/project.json").read()
    show.script("script", "run", str(TITLE), "--as-admin")
    show.until("the title shows the computed text", lambda: "Lap 1:23.4" in show.cli("agent", "call", "titles.get", '{"title":"5"}', "--control", "127.0.0.1:%d" % show.control, "--grant", "graphics-read"))
    passed("a module writes the text it computed into a title: Lap 1:23.4")

    # A cutter, while the second client watches the program. Cuts that it saw one revision apart are in the order of the module.
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    watcher = Watcher(show)
    show.script("script", "run", str(CUTTER))
    steps = lambda: [(a[1], b[1]) for a, b in zip(watcher.seen, watcher.seen[1:]) if b[2] == a[2] + 1 and a[1] != b[1]]
    show.until("the second client sees six cuts", lambda: len(steps()) >= 6, 60)
    show.script("script", "stop", str(CUTTER))
    watcher.end()
    expect(all(b == a % 3 + 1 for a, b in steps()), "the cuts are out of order: %s" % steps()[:20])
    settled = show.status()["realized_program"]
    time.sleep(0.5)
    expect(show.status()["realized_program"] == settled, "a stopped cutter still cuts")
    log = show.log_of(CUTTER)
    expect(log[0][0] == "started" and ("said", "cutter runs") in log and log[-1][0] == "stopped", "log of the cutter: %s" % log[:4])
    passed("a cutter cuts from input to input until it is stopped; the second client saw %d cuts one after the other" % len(steps()))

    # The memory bomb.
    show.script("script", "create", "--wasm", module("bomb"), str(BOMB), "Bomb")
    show.script("script", "run", str(BOMB))
    show.until("the bomb fails", lambda: show.run_state(BOMB) == "faulted")
    log = show.ended_log(BOMB)
    expect(("said", "pages 16") in log and log[-1][0] == "failed" and "out of bounds" in log[-1][1], "log of the bomb: %s" % log)
    passed("a memory bomb gets 16 pages and fails: " + log[-1][1])

    # An endless loop ends by its budget. How it weighs on the frames is wasm_load.py's question.
    show.script("script", "create", "--wasm", module("spin"), str(SPIN), "Spin")
    show.script("script", "run", str(SPIN))
    show.until("the endless loop ends", lambda: show.run_state(SPIN) == "faulted", 60)
    log = show.ended_log(SPIN)
    expect(log[-1][0] == "failed" and "without a wait" in log[-1][1], "log of an endless loop: %s" % log)
    passed("an endless loop is ended by its budget: " + log[-1][1])

    # An agent sees the same, and gets no further than its grant.
    now = show.agent("show.get", {})
    raw = open(module("bomb"), "rb").read()
    piece = {"sha256": digest("bomb"), "bytes": len(raw), "data": base64.b64encode(raw).decode(),
             "project": now["project"], "log": now["log"], "retryKey": "send-bomb"}
    try: show.agent("scripts.send", piece); raise AssertionError
    except Failed as why: expect("grant_required" in str(why), "a module without a grant: %s" % why)
    link = ["--control", "127.0.0.1:%d" % show.control, "--project", now["project"], "--grant", "edit"]
    sent = json.loads(show.cli("agent", "call", "scripts.send", json.dumps(dict(piece, project=now["project"], log=now["log"], retryKey="send-bomb")), *link))
    show.agent("scripts.module", {"script": "14", "name": "From an agent", "manifest": sent["manifest"]}, "edit")
    told = show.agent("scripts.log", {"script": str(BOMB)})
    expect([(r["kind"], r["text"]) for r in told["lines"]] == show.log_of(BOMB), "an agent reads another log: %s" % told)
    expect((show.row(14).get("module") or {}).get("sha256") == digest("bomb"), "the agent's script runs another module")
    passed("an agent session sends a module, saves its script and reads the same log")

    # An agent runs and stops the one script that the operator named.
    def agent_change(method, script, key, *grant, **more):
        now = show.agent("show.get", {})
        args = {"project": now["project"], "log": now["log"], "revision": now["revision"], "retryKey": key, "script": str(script), **more}
        return json.loads(show.cli("agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % show.control, "--project", now["project"], *grant))
    for grant in (["--grant", "edit"], ["--grant", "script:%d" % BOMB]):
        try: agent_change("scripts.run", CUTTER, "no", *grant); raise AssertionError
        except Failed as why: expect("grant_required" in str(why), "a run without its grant: %s" % why)
    expect(show.run_state(CUTTER) == "idle", "a refused run started")
    mine = ["--grant", "script:%d" % CUTTER]
    agent_change("scripts.run", CUTTER, "go", *mine)
    show.until("the agent's run waits", lambda: show.run_state(CUTTER) == "waiting")
    run = str(show.row(CUTTER)["run"]["Waiting"]["run"])
    show.script("script", "run", str(SPIN))
    try: agent_change("scripts.stop", CUTTER, "wrong", *mine, run=str(int(run) + 1)); raise AssertionError
    except Failed as why: expect("not_found" in str(why), "a stop of another script's run: %s" % why)
    agent_change("scripts.stop", CUTTER, "halt", *mine, run=run)
    show.until("the agent stopped its run", lambda: show.run_state(CUTTER) == "idle")
    log = show.log_of(CUTTER)
    expect(any(k == "started" and "by an agent" in t for k, t in log) and log[-1][0] == "stopped" and "by an agent" in log[-1][1], "the log does not name the agent: %s" % log[-3:])
    journal = open(show.bundle + "/journal/journal.log", errors="replace").read()
    expect(journal.count('agent-') >= 2, "the journal has no record of the agent's commands")
    show.script("script", "stop", "all")
    passed("an agent runs and stops only the script it was granted, by its run; log and journal say it was an agent")

    # Nor does a shortcut carry an agent past its grants, neither one it saves nor one it finds.
    def agent_shortcut(method, key, grants, refused="", **more):
        now = show.agent("show.get", {})
        args = {"project": now["project"], "log": now["log"], "revision": now["revision"], "retryKey": key, "shortcut": "61", **more}
        try: show.cli("agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % show.control, "--project", now["project"], "--grant", grants)
        except Failed as why:
            expect(refused and "grant_required" in str(why) and refused in str(why), "%s with %s: %s" % (method, grants, why))
            return
        expect(not refused, "%s was accepted with %s" % (method, grants))
    # Previewing the input on Program, or the input already on Preview, is refused, and the shortcut then starts nothing.
    shown = show.agent("show.get", {})
    spare = next(str(n) for n in range(1, int(shown["inputCount"]) + 1) if str(n) not in (shown["program"], shown["preview"]))
    named, looks = "script:%d" % CUTTER, "preview:" + spare
    saved = {"create": True, "name": "Cutter", "enabled": True, "steps": [looks, named]}
    agent_shortcut("shortcuts.save", "sc-1", "edit,switch", "Step 2 (%s)" % named, **saved)
    agent_shortcut("shortcuts.save", "sc-2", "edit," + named, "Step 1 (preview)", **saved)
    agent_shortcut("shortcuts.save", "sc-3", "edit,switch," + named, **saved)
    at = show.status()["revision"]
    agent_shortcut("shortcuts.run", "sc-4", "automation,edit,switch", "Step 2 of shortcut 61 starts script %d" % CUTTER)
    expect(show.status()["revision"] == at and show.run_state(CUTTER) == "idle", "a refused shortcut did something")
    agent_shortcut("shortcuts.run", "sc-5", "automation," + named)
    show.until("the shortcut's script waits", lambda: show.run_state(CUTTER) == "waiting")
    show.script("script", "stop", str(CUTTER))
    agent_shortcut("shortcuts.remove", "sc-6", "edit")

    # What an agent leaves for others needs the grant of each action in it, and only a script that its launch names is replaced.
    def agent_save(method, key, grants, refused="", **more):
        now = show.agent("show.get", {})
        args = {"project": now["project"], "log": now["log"], "revision": now["revision"], "retryKey": key, **more}
        at = show.status()["revision"]
        try: show.cli("agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % show.control, "--project", now["project"], "--grant", grants)
        except Failed as why:
            expect(refused and "grant_required" in str(why) and refused in str(why), "%s with %s: %s" % (method, grants, why))
            return expect(show.status()["revision"] == at, "a refused %s changed the show" % method)
        expect(not refused, "%s was accepted with %s" % (method, grants))
    cue = {"list": "62", "name": "Later", "cues": [{"cue": "1", "name": "A", "autoFollow": False, "steps": [{"kind": "wait", "frames": 5}, {"kind": "stream", "target": "1", "on": True}]}]}
    agent_save("cuesheets.create", "co-1", "edit,automation,switch,media,audio", "Step 2 (stream) of cue 1 needs the launch grant stream", **cue)
    again = {"script": "14", "name": "Other", "manifest": sent["manifest"]}
    agent_save("scripts.module", "co-2", "edit", "Script 14 exists", **again)
    agent_save("scripts.remove", "co-3", "edit", "does not name script 14", script="14")
    agent_save("scripts.module", "co-4", "edit,script:14", **again)
    expect(show.row(14)["name"] == "Other", "the named script was not replaced: %s" % show.row(14))
    # Undo would swap the text behind the number just as well.
    step = show.agent("show.get", {})["nextUndo"]
    agent_save("history.undo", "co-5", "history,edit,switch,automation", "needs the launch grant script:14", edit=step)
    agent_save("history.undo", "co-6", "history,script:14", edit=step)
    expect(show.row(14)["name"] != "Other", "the undo did not bring the script back: %s" % show.row(14))
    passed("an agent saves no stream start without the grant stream, and replaces, removes and undoes only the script that its launch names")
    passed("a shortcut starts a script for an agent, and takes one from it, only with that script's grant")

    actors(show)
    automation(show)
    from_catalogue(show)

    # A restart in the middle of a run.
    show.script("script", "run", str(CUTTER))
    show.until("the cutter waits", lambda: show.run_state(CUTTER) == "waiting")
    took = show.stop()
    text = open(show.bundle + "/project.json").read()
    expect(digest("cutter") in text and base64.b64encode(open(module("cutter"), "rb").read()).decode()[:60] not in text, "the project holds the digest and not the bytes")
    show.start()
    row = show.row(CUTTER)
    expect(row.get("issue") == "script_interrupted" and tag(row["run"]) == "idle", "after the restart: %s" % row)
    show.script("script", "run", str(TITLE), "--as-admin")
    show.until("the stored module runs again", lambda: ("done", "") in show.log_of(TITLE))
    took = max(took, show.stop(signal.SIGINT))
    passed("a restart keeps the modules by digest and says that the cutter was cut off; SIGTERM and SIGINT stop the daemon in %.1f s at most" % took)

    # A crash in the middle of a long wait. The run comes back held, with its memory.
    show.start()
    show.script("script", "create", "--wasm", module("laps"), str(LAPS), "Laps", "--as-admin")
    show.script("script", "run", str(LAPS))
    said = lambda: [text for kind, text in show.log_of(LAPS) if kind == "said"]
    show.until("two laps", lambda: len(said()) == 2)
    time.sleep(1.2)
    show.child.send_signal(signal.SIGKILL)
    show.child.wait(10)
    files = {name: os.path.getsize(show.bundle + "/journal/" + name) for name in ("script_runs", "script_log.jsonl")}
    show.start()
    row = show.row(LAPS)
    expect(row.get("held") and not row.get("issue") and tag(row["run"]) == "idle", "after the crash: %s" % row)
    program = show.status()["realized_program"]
    time.sleep(2.5)
    expect(show.status()["realized_program"] == program and len(said()) == 2, "a held run went on by itself")
    ticket = show.asked("script", "show", str(LAPS))["detail"]["ticket"]
    show.script("script", "resume", str(LAPS), "ticket:" + ticket)
    show.until("the third lap", lambda: "lap 3" in said())
    kinds = [kind for kind, _ in show.log_of(LAPS)]
    expect(said()[:3] == ["lap 1", "lap 2", "lap 3"] and "held" in kinds, "log over the crash: %s" % show.log_of(LAPS))
    show.script("script", "stop", str(LAPS))
    show.stop()
    passed("after SIGKILL a run is held (%d bytes saved), stands still, and once resumed goes on with lap 3; its log has the lines from before" % files["script_runs"])

    # A project with scripts in text only.
    plain = Show("text")
    plain.script("script", "create", "3", "Plain", "text:cut 2", "--as-admin")
    plain.stop()
    first = open(plain.bundle + "/project.json", "rb").read()
    plain.start(); plain.stop()
    second = open(plain.bundle + "/project.json", "rb").read()
    frames = re.compile(rb'("observed_frame"\s*:\s*)\d+')
    expect(frames.sub(rb"\1N", first) == frames.sub(rb"\1N", second), "a text-only project changed on a restart")
    expect(b"wasm" not in second and b"module" not in second, "a text-only project mentions modules")
    passed("a project with text scripts only is the same to the byte after a restart, but for the frame it was seen at (%d bytes)" % len(second))


def judge(run):
    """Runs a script's checks; the first that fails ends it with the daemon's last words."""
    try: run()
    except Failed as why:
        print("FAIL " + str(why)[:1800], file=sys.stderr)
        for path in glob.glob(WORK + "/*.err"): print(path, open(path, errors="replace").read()[-1200:], file=sys.stderr)
        sys.exit(1)
    finally:
        subprocess.run(["pkill", "-KILL", "-f", "freemixd serve " + WORK], check=False)


if __name__ == "__main__": judge(main)
