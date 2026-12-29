"""Tries scripts on the real freemixd and then runs them. Run by script_try_daemon.sh."""
import hashlib, json, os, threading, time
from web_cdp import WORK
from web_daemon import Daemon
from frame_judge import Frames
from wasm_daemon import Session, Show, expect, judge, module, pace, passed

TEXT, CUTTER, SPIN, REFUSED, TITLE, ENDS, GUARDED, READS = 1, 2, 3, 4, 5, 6, 7, 8

# Cuts four times with waits, says what it does, then asks for an input that is not there.
MODULE = """(module
  (import "freemix_v1" "cut" (func $cut (param i32 i32)))
  (import "freemix_v1" "wait" (func $wait (param i64)))
  (import "freemix_v1" "log" (func $log (param i32 i32)))
  (memory 1)
  (data (i32.const 0) "round")
  (func (export "run") (local $n i32)
    (loop $again
      (call $log (i32.const 0) (i32.const 5))
      (call $cut (i32.add (i32.const 2) (i32.and (local.get $n) (i32.const 1))) (i32.const 0))
      (call $wait (i64.extend_i32_u (i32.add (i32.const 7) (local.get $n))))
      (local.set $n (i32.add (local.get $n) (i32.const 1)))
      (br_if $again (i32.lt_u (local.get $n) (i32.const 4))))
    (call $cut (i32.const 1) (i32.const 0))
    (call $cut (i32.const 99) (i32.const 0))))
"""


def files(show):
    """Name and digest of every file of the project. Not the lock, and not the mark of how far the clock of an idle show has come."""
    out = {}
    for at, _, names in os.walk(show.bundle):
        for name in names:
            path = os.path.join(at, name)
            if name not in (".writer.lock", "journal_progress"): out[os.path.relpath(path, show.bundle)] = hashlib.sha256(open(path, "rb").read()).hexdigest()
    return out


class Pictures(threading.Thread):
    """Reads the Program picture again and again on its own connection."""
    def __init__(self, show):
        super().__init__(daemon=True)
        self.link, self.key, self.seen, self.count, self.over = show.connect(), show.keys["viewer"], set(), 0, False
        self.start()

    def run(self):
        while not self.over:
            self.link.request("GET", "/api/monitor/program", None, {"Authorization": "Bearer " + self.key})
            answer = self.link.getresponse()
            body = answer.read()
            expect(answer.status == 200 and len(body) > 100, "the Program picture: %d" % answer.status)
            self.seen.add(hashlib.sha256(body).hexdigest())
            self.count += 1
            time.sleep(0.02)

    def end(self):
        self.over = True
        self.join(10)
        return self.seen


def tried(show, script, *words, **more): return show.asked("script", "try", str(script), *words, **more)["trial"]


def commands(trial, verdict="accepted"): return [(r["at"], r["text"]) for r in trial["lines"] if r.get("verdict") == verdict]


def play(show, script, trial):
    """Compare the saved run with the frame numbers and messages of its trial."""
    expect(not show.log_of(script), "the script ran before")
    show.script("script", "run", str(script))
    show.ended_log(script)
    rows = show.asked("script", "log", str(script), "after:0")["log"]["lines"]
    acted = [r["frame"] for r in rows if r["kind"] == "acted"]
    want = sorted({at for at, _ in commands(trial)})
    offsets = [f - acted[0] for f in acted]
    expect(offsets == want, "frames of the run %s, of the trial %s" % (offsets, want))
    said = [r["text"] for r in rows if r["kind"] == "said"]
    expect(said == [r["text"] for r in trial["lines"] if r["kind"] == "said"], "the run said %s" % said)
    if trial["state"] == "failed":
        expect(rows[-1]["kind"] == "failed" and trial["issue"] in rows[-1]["text"] and show.run_state(script) == "faulted",
               "the run ended with %s, the trial with %s" % (rows[-1], trial["issue"]))
    else:
        expect(rows[-1]["kind"] == "done" and show.run_state(script) == "idle", "the run ended with %s" % rows[-1])
    return rows


def main():
    show = Show("try", media=("--native-media",))
    Daemon.make_title(show)
    path = os.path.join(WORK, "ends.wat")
    open(path, "w").write(MODULE)
    show.script("script", "create", str(TEXT), "Text", "text:cut 2\nwait 12\ncut id 3\nwait 200\ncut 1\n", "--as-admin")
    show.script("script", "create", str(REFUSED), "Refused", "text:cut 2\nwait 5\nmute 1\npreview 99\n", "--as-admin")
    for n, name in ((CUTTER, "cutter"), (SPIN, "spin")): show.script("script", "create", "--wasm", module(name), str(n), name, "--as-admin")
    show.script("script", "create", "--wat", path, str(ENDS), "Ends", "--as-admin")
    show.script("script", "create", str(TITLE), "Title", 'text:title_text 5, 1, "x"\n', "--as-admin")
    # The first cut is refused by our own transition, independent of daemon timing.
    guarded = "transition fade, 3, 3\nlet ok = try cut 4\nif not ok\nmute 1\nwait 4\ncut 4\nend\n"
    show.script("script", "create", str(GUARDED), "Guarded", "text:" + guarded, "--as-admin")
    # Reads an overlay that it put there itself, and a mix that this show does not have.
    reads = "overlay 1, 3\nif overlay 1 == 3\npreview id of overlay 1\nend\nwait 5\nlet other = program 2\n"
    show.script("script", "create", str(READS), "Reads", "text:" + reads, "--as-admin")
    # A title on Program: a picture that moves by itself would show nothing.
    show.switch("preview", {"input": 5})
    show.switch("cut")
    show.until("the title is on Program", lambda: show.status()["realized_program"] == 5)
    time.sleep(3)

    # While scripts are tried, nothing moves.
    start = Pictures(show)
    time.sleep(1)
    expect(len(start.end()) == 1, "the Program picture of this show does not stand still by itself")
    pictures, before, at = Pictures(show), files(show), show.status()
    began = time.monotonic()
    text = tried(show, TEXT)
    module_ends = tried(show, ENDS)
    cutter = tried(show, CUTTER)
    endless = tried(show, SPIN)
    refused = tried(show, REFUSED)
    retry = tried(show, GUARDED)
    places = tried(show, READS)
    took = time.monotonic() - began
    seen, now = pictures.end(), show.status()
    expect(len(seen) == 1 and seen == start.seen, "the Program picture changed %d times" % (len(seen) - 1))
    expect("journal/journal.log" in before and "project.json" in before, "the files of the project: %s" % sorted(before))
    expect(files(show) == before, "files changed: %s" % sorted(k for k in set(before) | set(files(show)) if before.get(k) != files(show).get(k)))
    expect((now["revision"], now["realized_program"]) == (at["revision"], at["realized_program"]), "the show changed: %s" % now)
    expect(all(show.run_state(n) == "idle" and not show.log_of(n) for n in range(1, READS + 1)), "a trial left a run or a log")
    expect(text["state"] == "done" and commands(text) == [(0, "cut 2"), (12, "cut id 3"), (212, "cut 1")] and text["waits"] == 2, "text: %s" % text)
    expect([r["input"]["id"] for r in text["lines"] if r["kind"] == "command"] == [2, 3, 1] and all(r["input"]["name"] for r in text["lines"] if r["kind"] == "command"),
           "the inputs that the text would take: %s" % text)
    expect(not [r for r in refused["lines"] + retry["lines"] if r.get("verdict") == "refused" and "input" in r], "a refused command names an input: %s %s" % (refused, retry))
    expect(cutter["state"] == "cut" and cutter["issue"] == "rows" and len(cutter["lines"]) == 128 and cutter["unlisted"] == 1, "cutter: %s" % str(cutter)[:600])
    expect(all(t["unlisted"] == 0 for t in (text, module_ends, endless, refused, retry, places)), "a short trial says that lines are missing")
    expect(endless["state"] == "failed" and endless["issue"].startswith("script_failed:instructions:") and endless["instructions"] > 10**6, "endless: %s" % endless)
    expect([at for at, _ in commands(module_ends)] == [0, 7, 15, 24] and commands(module_ends, "dropped") == [(34, "cut 1")], "the module: %s" % module_ends)
    expect(refused["state"] == "failed" and commands(refused, "dropped") == [(5, "mute 1")] and commands(refused, "refused") == [(5, "preview 99")], "refused: %s" % refused)
    expect(retry["state"] == "done" and commands(retry) == [(0, "transition fade, 3, 3"), (0, "mute 1"), (4, "cut 4")] and
           commands(retry, "refused") == [(0, "cut 4")] and retry["lines"][1].get("code") == "conflict", "guarded trial: %s" % retry)
    expect(commands(places) == [(0, "overlay 1, 3"), (0, "preview id 3")] and places["state"] == "failed" and
           places["issue"].startswith("script_failed:runtime:6:"), "a script that reads an overlay and a mix: %s" % places)
    passed("seven scripts were tried in %.1f s: revision %d, %d files and %d reads of the Program picture are the same" % (took, at["revision"], len(before), pictures.count))

    # The same scripts for real, on the same show.
    for script, trial in ((ENDS, module_ends), (TEXT, text)):
        watch = Session(show, show.keys["viewer"])
        play(show, script, trial)
        end = show.status()["revision"]
        watch.read(lambda: '"revision": %d' % end in json.dumps(watch.batches))
        cuts = programs(watch.batches)
        expect(cuts == [int(t.split()[-1]) for _, t in commands(trial)], "the run cut to %s, the trial listed %s" % (cuts, commands(trial)))
        watch.close()
    expect(module_ends["state"] == "failed" and commands(module_ends, "refused")[0][1] == "cut 99", "module: %s" % module_ends)
    passed("run for real, a module and a text did what their trials listed: the same cuts on the same frames, the same words and the same end")
    rows = play(show, GUARDED, retry)
    expect([r["text"] for r in rows if r["kind"] == "acted"] == ["2 actions, 1 handled refusal (conflict)", "1 action"], "guarded log: %s" % rows)
    show.until("the delayed retry reached Program", lambda: show.status()["realized_program"] == 4)
    passed("a busy switcher refused one cut, the fallback ran and the retry reached Program four frames later")

    # Rights, and an agent.
    trial = tried(show, TITLE)
    expect(trial["state"] == "failed" and trial["issue"] == "permission_denied" and not trial["lines"], "an operator tried what it may not run: %s" % trial)
    said = show.script("script", "try", str(TEXT), key="viewer", fails=True)
    got = show.agent("scripts.try", {"script": str(TEXT)})
    expect(got["state"] == "done" and [r["text"] for r in got["lines"] if r.get("verdict") == "accepted"] == ["cut 2", "cut id 3", "cut 1"], "an agent: %s" % got)
    passed("who may not run a script may not try it (%s), and an agent reads the same trial" % said.strip()[-90:])

    # The frame clock with four people who try endless modules.
    time.sleep(256 / 30 + 1)
    frames, over = Frames(show), []
    frames.begin(pace(show, 4))
    def press():
        while not over: tried(show, SPIN)
    crowd = [threading.Thread(target=press, daemon=True) for _ in range(4)]
    for t in crowd: t.start()
    busy = pace(show, 10)
    over.append(1)
    for t in crowd: t.join(30)
    state, said = frames.verdict("four endless trials", busy)
    frames.end()
    expect(state != "fail", said)
    show.stop()
    if state == "none": print("NOT JUDGED: whether four people who try endless modules at once cost a frame: " + said, flush=True)
    else: passed("four people trying endless modules at once: " + said)


def programs(batches):
    """The inputs that Program was cut to, from the events that every client gets."""
    out = []
    for batch in batches:
        events = batch["Server"]["0"]["DurableEventBatch"]["0"]["events"]
        states = [json.loads(e["payload"])["DesiredSwitcher"]["program"] for e in events if e["event_type"] == "desired_switcher"]
        out += states[-1:]      # of one commit, as it left the show
    return out


judge(main)
