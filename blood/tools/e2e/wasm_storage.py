"""Modules of scripts on the disk of a real show. Run by wasm_storage.sh."""
import glob, os, shutil, signal, time
from web_cdp import WORK
from wasm_daemon import Show, digest, expect, judge, module, passed

CUTTER, LAPS, SPIN, TITLE = 1, 2, 3, 4


def stored(show):
    """The modules in the project folder by digest."""
    out = {}
    for path in glob.glob(show.bundle + "/assets/*/*"):
        with open(path, "rb") as f:
            if f.read(4) == b"\0asm": out[os.path.basename(path)] = path
    return out


def save(show, script, name, verb="create"):
    words = ["script", verb, "--wasm", module(name), str(script)] + (["name:" + name] if verb == "edit" else [name])
    return show.script(*words, "--as-admin")


def crash(show):
    show.child.send_signal(signal.SIGKILL)
    show.child.wait(10)


def main():
    show = Show("storage")
    for script, name in ((CUTTER, "cutter"), (LAPS, "laps"), (SPIN, "spin"), (TITLE, "title")): save(show, script, name)

    # A new module for a script that runs.
    show.script("script", "run", str(CUTTER))
    show.until("the cutter waits", lambda: show.run_state(CUTTER) == "waiting")
    said = show.script("script", "edit", str(CUTTER), "--wasm", module("bomb"), "--as-admin", fails=True)
    expect("running" in said or "script_running" in said, "a module was replaced under a run: %s" % said)
    waits = lambda: show.row(CUTTER)["run"]["Waiting"]["waits"]
    first = waits()
    show.until("the run goes on", lambda: waits() > first + 3)
    expect(show.row(CUTTER)["module"]["sha256"] == digest("cutter"), "the row names another module")
    show.script("script", "stop", str(CUTTER))
    show.script("script", "edit", str(CUTTER), "--wasm", module("bomb"), "--as-admin")
    expect(show.row(CUTTER)["module"]["sha256"] == digest("bomb"), "the new module was not taken after the stop")
    passed("a new module for a running script is refused and the run goes on with its own; after a stop it is taken")

    # Undo needs the old module while the show runs, and nobody needs it after a restart.
    expect(digest("cutter") in stored(show), "the replaced module is gone while it can still be undone")
    show.script("script", "run", str(LAPS))
    lap = lambda s: [text for kind, text in s.log_of(LAPS) if kind == "said"]
    show.until("two laps", lambda: len(lap(show)) == 2)
    time.sleep(1.2)
    crash(show)
    show.start()
    kept = stored(show)
    expect(set(kept) == {digest(n) for n in ("bomb", "laps", "spin", "title")}, "modules after the restart: %s" % sorted(kept))
    expect(show.row(LAPS).get("held"), "the run is not held: %s" % show.row(LAPS))
    passed("after a restart the module that no script names is cleared away, and that of a held run is kept")

    # Another station gets a copy of the folder.
    show.stop()
    copy = os.path.join(WORK, "station.freemix")
    shutil.copytree(show.bundle, copy, ignore=shutil.ignore_patterns(".writer.lock"))
    other = Show("station")
    expect(other.bundle == copy and set(stored(other)) == set(kept), "the copy has other modules")
    expect(all(not other.row(n).get("issue") for n in (CUTTER, LAPS, SPIN, TITLE)) and other.row(LAPS).get("held"), "the rows of the copy: %s" % other.asked("scripts")["rows"])
    ticket = other.asked("script", "show", str(LAPS))["detail"]["ticket"]
    other.script("script", "resume", str(LAPS), "ticket:" + ticket)
    other.until("the third lap on the other station", lambda: "lap 3" in lap(other))
    other.stop()
    passed("a copied project runs on another station, and its held run goes on there with lap 3")

    # A lost and a damaged file.
    os.remove(kept[digest("title")])
    with open(kept[digest("spin")], "r+b") as f:
        f.seek(40)
        f.write(b"\xff\xff\xff\xff")
    show.start()
    issues = {n: show.row(n).get("issue") for n in (CUTTER, SPIN, TITLE)}
    expect(issues == {CUTTER: None, SPIN: "script_module_damaged", TITLE: "script_module_missing"}, "issues: %s" % issues)
    told = {r["script"]: r.get("issue") for r in show.agent("scripts.list", {})["scripts"]}
    expect(told[str(SPIN)] == "script_module_damaged" and told[str(TITLE)] == "script_module_missing", "an agent reads %s" % told)
    words = show.script("scripts")
    expect("script_module_damaged" in words and "script_module_missing" in words, "the command line says: %s" % words)
    show.script("script", "run", str(SPIN))
    show.until("the damaged one fails", lambda: show.run_state(SPIN) == "faulted")
    show.script("script", "stop", str(SPIN))
    at = show.status()
    show.switch("cut")
    show.until("the show cuts", lambda: show.status()["realized_program"] != at["realized_program"])
    passed("with a lost and a damaged module the show starts and cuts, and rows, command line and agent say which is which")

    # The same files again mend both, also over a restart.
    for script, name in ((SPIN, "spin"), (TITLE, "title")): save(show, script, name, "edit")
    expect(not show.row(SPIN).get("issue") and not show.row(TITLE).get("issue"), "sent again, the rows still complain")
    show.stop()
    show.start()
    expect(not show.row(SPIN).get("issue") and not show.row(TITLE).get("issue") and set(stored(show)) == set(kept), "after a restart: %s" % show.asked("scripts")["rows"])
    show.stop()
    passed("sending the same files again mends both, for good")


judge(main)
