"""Failing scripts on a daemon whose disk takes 0.4 s for each sync. Run by script_log_slow.sh with slow_disk.c in the daemon.

The log is read all the time from the start to well after the end. It must never say that somebody stopped the script."""
import os, time
from web_cdp import WORK
from wasm_daemon import Show, expect, judge, passed, tag

TEXT, MODULE = 1, 2
WAT = """(module (import "freemix_v1" "cut" (func $cut (param i32 i32))) (memory 1)
  (func (export "run") (call $cut (i32.const 99) (i32.const 0))))"""


def watch(show, script):
    """[(state in the list, lines of the log)], once for each change, until 2 s after the log says "failed"."""
    seen, end, told = [], time.monotonic() + 40, False
    while time.monotonic() < end:
        state = tag(show.row(script)["run"])
        lines = [(r["kind"], r["text"]) for r in show.asked("script", "log", str(script), "after:0")["log"]["lines"]]
        if not seen or seen[-1] != (state, lines): seen.append((state, lines))
        if not told and any(kind == "failed" for kind, _ in lines): told, end = True, time.monotonic() + 2
    return seen


def main():
    show = Show("slow")
    path = os.path.join(WORK, "refused.wat")
    open(path, "w").write(WAT)
    show.script("script", "create", str(TEXT), "Text", "text:cut 2\nwait 30\npreview 99\n", "--as-admin")
    show.script("script", "create", "--wat", path, str(MODULE), "Module", "--as-admin")
    waited = []
    for script, reason in ((TEXT, "script_failed:refused:3:"), (MODULE, "script_failed:refused:1:1")):
        show.script("script", "run", str(script))
        seen = watch(show, script)
        kinds = [kind for kind, _ in seen[-1][1]]
        expect(not any(kind == "stopped" for _, lines in seen for kind, _ in lines), "script %d failed, and its log says that it was stopped: %s" % (script, seen))
        expect(seen[-1][0] == "faulted" and kinds.count("failed") == 1 and kinds[-1] == "failed" and reason in seen[-1][1][-1][1], "script %d ended with %s" % (script, seen[-1]))
        waited += [script for state, lines in seen if state == "faulted" and lines and lines[-1][0] != "failed"]
    # Without this the disk was not slow, and the run shows nothing.
    expect(waited, "the log was never read while a failure waited for the disk")
    show.stop()
    passed("on a disk that takes 0.4 s for a sync the log of two failed scripts never says stopped, and its first line about the end has the reason (read %d times before that line)" % len(waited))


judge(main)
