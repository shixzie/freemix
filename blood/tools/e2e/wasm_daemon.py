"""WebAssembly scripts on the real freemixd, driven only through freemix-cli and HTTP. Run by wasm_daemon.sh."""
import base64, glob, hashlib, json, os, re, signal, subprocess, sys, threading, time
from web_daemon import Daemon
from web_cdp import BIN, WORK, Failed

MODULES = os.environ["FM_MODULES"]
TITLE, CUTTER, BOMB, LAPS, SPIN = 11, 12, 13, 15, 21      # script numbers; SPIN and the seven after it


def passed(text): print("PASS " + text, flush=True)


def expect(good, text):
    if not good: raise Failed(text)


def module(name): return os.path.join(MODULES, name + ".wasm")


def digest(name): return hashlib.sha256(open(module(name), "rb").read()).hexdigest()


class Show(Daemon):
    def make_title(self): pass

    def script(self, *words, key="admin", fails=False):
        """One freemix-cli process. A failure gives its exit code and message."""
        done = subprocess.run([os.path.join(BIN, "freemix-cli"), "remote", "127.0.0.1:%d" % self.control, *words], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=30, env=self.env(FREEMIX_CONTROL_TOKEN=self.keys[key]))
        expect((done.returncode != 0) == fails, "%s: exit %d: %s %s" % (" ".join(words), done.returncode, done.stdout[-500:], done.stderr[-500:]))
        return done.stderr if fails else done.stdout

    def asked(self, *words, **more): return json.loads(self.script(*words, "--json", **more))

    def log_of(self, script):
        rows, after = [], 0
        while True:
            page = self.asked("script", "log", str(script), "after:%d" % after)["reply"]["log"]
            rows += page["lines"]
            if not page["more"]: return [(r["kind"], r["text"]) for r in rows]
            after = page["lines"][-1]["line"]

    def row(self, script):
        for row in self.asked("scripts")["reply"]["rows"]:
            if row["script"] == script: return row
        raise Failed("no script %d" % script)

    def run_state(self, script): return tag(self.row(script)["run"])

    def until(self, what, good, seconds=20):
        end = time.monotonic() + seconds
        while not good():
            expect(time.monotonic() < end, "not in %d s: %s" % (seconds, what))
            time.sleep(0.05)

    def stats(self):
        page = self.asked("stats")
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


def figures(p): return "work p50 %.2f p99 %.2f worst %.2f of %.2f ms, late %d, skipped %d" % (*(p["show." + k] / 1000 for k in ("work_p50", "work_p99", "work_max", "budget")), p["show.late"], p["show.skipped"])


def main():
    show = Show("wasm")
    Daemon.make_title(show)
    rate = show.status()["frame_rate_num"] / show.status()["frame_rate_den"]

    # Rights.
    before = show.status()["revision"]
    said = show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", key="operator", fails=True)
    said += show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", fails=True)
    expect("switch" in said, "the refusal names the right that is missing: " + said)
    expect(show.status()["revision"] == before and show.asked("scripts")["reply"]["rows"] == [], "a refused module changes the show")
    passed("an Operator cannot upload a module, and a Graphics session cannot save one that switches")

    # A title from text that the module computed, seen by another client.
    show.script("script", "create", "--wasm", module("title"), str(TITLE), "Lap time")
    expect(os.path.exists(module("title")) and any(digest("title") in p for p in glob.glob(show.bundle + "/**", recursive=True)), "the bundle has no file named by the module's digest")
    manifest = open(show.bundle + "/project.json").read()
    show.script("script", "run", str(TITLE), "--as-admin")
    show.until("the title shows the computed text", lambda: "Lap 1:23.4" in json.dumps(show.agent("titles.get", {"title": "5"})))
    passed("a module writes the text it computed into a title: Lap 1:23.4")

    # A cutter, while the second client watches the program.
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    watcher = Watcher(show)
    show.script("script", "run", str(CUTTER))
    time.sleep(3)
    show.script("script", "stop", str(CUTTER))
    seen = watcher.end()
    cuts = [b[1] for a, b in zip(seen, seen[1:]) if a[1] != b[1]]
    expect(len(cuts) >= 3 * rate / 5 * 0.6, "the second client saw only %d cuts" % len(cuts))
    expect(all(b == a % 3 + 1 for a, b in zip(cuts, cuts[1:])) or len(cuts) < 3 * rate / 5 * 0.95, "the cuts are out of order: %s" % cuts[:20])
    settled = show.status()["realized_program"]
    time.sleep(0.5)
    expect(show.status()["realized_program"] == settled, "a stopped cutter still cuts")
    log = show.log_of(CUTTER)
    expect(log[0][0] == "started" and ("said", "cutter runs") in log and log[-1][0] == "stopped", "log of the cutter: %s" % log[:4])
    passed("a cutter cuts every 5 frames until it is stopped; the second client saw %d cuts in 3 s at %.4g frames/s" % (len(cuts), rate))

    # The memory bomb.
    show.script("script", "create", "--wasm", module("bomb"), str(BOMB), "Bomb")
    show.script("script", "run", str(BOMB))
    show.until("the bomb fails", lambda: show.run_state(BOMB) == "faulted")
    log = show.log_of(BOMB)
    expect(("said", "pages 16") in log and log[-1][0] == "failed" and "out of bounds" in log[-1][1], "log of the bomb: %s" % log)
    passed("a memory bomb gets 16 pages and fails: " + log[-1][1])

    # Eight endless loops against the frame clock.
    for i in range(8): show.script("script", "create", "--wasm", module("spin"), str(SPIN + i), "Spin %d" % i)
    time.sleep(256 / rate + 1.5)
    idle = pace(show, 6)
    watcher = Watcher(show)
    for i in range(8): show.script("script", "run", str(SPIN + i))
    late, end, busy = idle["show.late"], time.monotonic() + 12, {}
    while time.monotonic() < end:
        for name, value in pace(show, 0.2).items(): busy[name] = max(busy.get(name, 0), value)
        # A loop that ended by its budget starts again, so that eight always run.
        for row in show.asked("scripts")["reply"]["rows"]:
            if row["script"] >= SPIN and tag(row["run"]) != "waiting" and tag(row["run"]) != "running": show.script("script", "run", str(row["script"]))
    watcher.end()
    print("tick idle: " + figures(idle), flush=True)
    print("tick with eight endless modules: " + figures(busy), flush=True)
    expect(busy["show.work_p99"] < busy["show.budget"] / 2, "99 of 100 ticks take less than half a frame")
    expect(busy["show.work_max"] < busy["show.budget"], "the worst tick fits in a frame")
    log = show.log_of(SPIN)
    expect(any(kind == "failed" and "without a wait" in text for kind, text in log), "log of an endless loop: %s" % log)
    passed("eight endless modules: worst tick %.2f of %.2f ms, and each ends by its budget; slowest read of the second client %.0f ms" % (busy["show.work_max"] / 1000, busy["show.budget"] / 1000, watcher.slowest * 1000))
    show.script("script", "stop", "all")

    # An agent sees the same, and gets no further than its grant.
    now = show.agent("show.get", {})
    raw = open(module("bomb"), "rb").read()
    piece = {"sha256": digest("bomb"), "bytes": len(raw), "data": base64.b64encode(raw).decode()}
    try: show.agent("scripts.send", piece); raise AssertionError
    except Failed as why: expect("grant_required" in str(why), "a module without a grant: %s" % why)
    link = ["--control", "127.0.0.1:%d" % show.control, "--project", now["project"], "--grant", "edit"]
    sent = json.loads(show.cli("agent", "call", "scripts.send", json.dumps(piece), *link))
    show.agent("scripts.module", {"script": "14", "name": "From an agent", "manifest": sent["manifest"]}, "edit")
    told = show.agent("scripts.log", {"script": str(BOMB)})
    expect([(r["kind"], r["text"]) for r in told["lines"]] == show.log_of(BOMB), "an agent reads another log: %s" % told)
    expect(digest("bomb") in show.asked("script", "show", "14")["reply"]["detail"]["text"]["source"], "the agent's script runs another module")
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
    ticket = show.asked("script", "show", str(LAPS))["reply"]["detail"]["ticket"]
    show.script("script", "resume", str(LAPS), "ticket:" + ticket)
    show.until("the third lap", lambda: "lap 3" in said())
    kinds = [kind for kind, _ in show.log_of(LAPS)]
    expect(said()[:3] == ["lap 1", "lap 2", "lap 3"] and "held" in kinds, "log over the crash: %s" % show.log_of(LAPS))
    show.script("script", "stop", str(LAPS))
    show.stop()
    passed("after SIGKILL a run is held (%d bytes saved), stands still, and once resumed goes on with lap 3; its log has the lines from before" % files["script_runs"])

    # A project with scripts in text only.
    plain = Show("text")
    plain.script("script", "create", "3", "Plain", "text:cut 2")
    plain.stop()
    first = open(plain.bundle + "/project.json", "rb").read()
    plain.start(); plain.stop()
    second = open(plain.bundle + "/project.json", "rb").read()
    frames = re.compile(rb'("observed_frame"\s*:\s*)\d+')
    expect(frames.sub(rb"\1N", first) == frames.sub(rb"\1N", second), "a text-only project changed on a restart")
    expect(b"wasm" not in second and b"module" not in second, "a text-only project mentions modules")
    passed("a project with text scripts only is the same to the byte after a restart, but for the frame it was seen at (%d bytes)" % len(second))


try: main()
except Failed as why:
    print("FAIL " + str(why)[:1800], file=sys.stderr)
    for path in glob.glob(WORK + "/*.err"): print(path, open(path, errors="replace").read()[-1200:], file=sys.stderr)
    sys.exit(1)
finally:
    subprocess.run(["pkill", "-KILL", "-f", "freemixd serve " + WORK], check=False)
