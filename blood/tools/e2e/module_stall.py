"""The file of a script's module on a disk that stands still, and on one that fails. Run by module_stall.sh. Linux only.

FM_MODULE_STALL_WRONG=1 lets nothing stand still or fail. The script must then say so and fail: it may not take a quick disk for a
show that did not wait."""
import mmap, os, re, signal, struct, threading, time
from web_cdp import WORK
from wasm_daemon import Show, digest, expect, judge, module, passed

SWAPS, SECOND, LAPS, OTHER, CUTTER = 1, 2, 3, 4, 5
STALL = 3.0
# More than the authority keeps at hand when no script names them: MAX_IDLE_MODULES in pkgs/control/script_wasm.blood.
VARIANTS = 8
HEALTHY, STANDS_STILL, FAILS = 0, 3, 4
WRONG = os.environ.get("FM_MODULE_STALL_WRONG") == "1"


class Disk:
    """What slow_disk.c does to the files of modules, from now for so many seconds."""
    def __init__(self, name):
        self.path = os.path.join(WORK, name + ".gate")
        with open(self.path, "wb") as f: f.write(bytes(16))
        with open(self.path, "r+b") as f: self.map = mmap.mmap(f.fileno(), 16)
        self.log = os.path.join(WORK, name + ".calls")

    def is_now(self, how, seconds=0.0):
        began = time.monotonic_ns()
        self.map[0:8] = struct.pack("=Q", began + int(seconds * 1e9))
        self.map[8:16] = struct.pack("=Q", HEALTHY if WRONG else how)
        return began

    def calls(self, since):
        """(thread, start in ns, time in us, path) of every open and read of a module's file."""
        rows = [line.rstrip("\n").split(" ", 4) for line in open(self.log)] if os.path.exists(self.log) else []
        return [(int(t), int(at), int(us), path) for op, t, at, us, path in rows if op in ("open", "read") and "/assets/" in path and int(at) >= since]


def variant(n):
    """The cutter with a section that no engine reads, so that each has its own digest."""
    path = os.path.join(WORK, "cutter-%d.wasm" % n)
    note = b"\x04note" + bytes([n])
    with open(module("cutter"), "rb") as f, open(path, "wb") as out: out.write(f.read() + bytes([0, len(note)]) + note)
    return path


def begin(name):
    """A show whose files of modules go through the shim. Its folder has to be there first: the shim wants its real path."""
    show = Show(name)
    show.stop()
    disk = Disk(name)
    root = os.path.realpath(show.bundle)
    show.more_env = dict(LD_PRELOAD=os.environ["FM_SHIM"], SLOW_ROOT=root, SLOW_SEE=root, SLOW_GATE=disk.path, SLOW_LOG=disk.log, SLOW_FILES="/assets/")
    show.start()
    return show, disk


def stands_still():
    show, disk = begin("still")
    # The show runs on the daemon's first thread. The opening may read; that is over.
    opened = time.monotonic_ns()
    texts = []
    for n in range(VARIANTS):
        show.script("script", "edit" if n else "create", *(["--wasm", variant(n), str(SWAPS)] + (["name:Swaps"] if n else ["Swaps"])), "--as-admin")
        texts.append(show.asked("script", "show", str(SWAPS))["detail"]["source"])
    expect(len(set(texts)) == VARIANTS, "the variants are not different modules")
    # Back to the last one that is at hand by itself. The one before it has been let go.
    named = lambda: show.row(SWAPS)["module"]["sha256"]
    names = [re.search("sha256=([0-9a-f]{64})", t).group(1) for t in texts]
    expect(named() == names[-1], "the script does not run the last variant: %s" % show.row(SWAPS))
    back = VARIANTS - 1
    while True:
        base = time.monotonic_ns()
        show.script_once("undo")
        back -= 1
        show.until("undo %d is there" % back, lambda: named() == names[back])
        show.until("undo %d can run" % back, lambda: not show.row(SWAPS).get("issue"))
        time.sleep(0.2)
        if any(names[back] in row[3] for row in disk.calls(base)): break
        expect(back > 2, "no undo had to read a module: they are all kept at hand")
    # The next two are not at hand either.
    before = show.stats()

    # What is wrong is told together at the end: a show that waits spoils every one of these.
    bad = []
    check = lambda good, text: good or bad.append(text)
    began = disk.is_now(STANDS_STILL, STALL)
    left = lambda: STALL - (time.monotonic_ns() - began) / 1e9
    show.script_once("undo")
    row = show.row(SWAPS)
    check(row["module"]["sha256"] == names[back - 1] and row.get("issue") == "script_module_unread", "the undo while the disk stood still: %s" % row)
    told = {}

    def ask(name, *words):
        try: told[name] = show.agent(*words)
        except Exception as why: told[name] = why

    slowest, cuts, looks = 0.0, 0, 0
    download = threading.Thread(target=ask, args=("download", "scripts.wat", {"script": str(SWAPS)}))
    download.start()
    while left() > STALL * 0.6:
        at = time.monotonic()
        show.switch("cut")
        slowest, cuts = max(slowest, time.monotonic() - at), cuts + 1
        time.sleep(0.1)
    # The save names the revision that it changes, so nothing else changes the show from here on.
    save = threading.Thread(target=ask, args=("save", "scripts.module", {"script": str(SECOND), "name": "Second", "manifest": texts[back - 2]}, "edit"))
    save.start()
    while left() > STALL * 0.15:
        at = time.monotonic()
        show.status()
        slowest, looks = max(slowest, time.monotonic() - at), looks + 1
        time.sleep(0.1)
    out = download.is_alive() and save.is_alive()
    download.join(20); save.join(20)
    show.until("the script can run", lambda: not show.row(SWAPS).get("issue"))
    skipped = show.stats()["show.skipped"] - before["show.skipped"]
    waited = [row for row in disk.calls(began) if row[1] < began + int(STALL * 1e9) and row[2] > STALL * 100_000]
    print("   %d cuts and %d looks while the disk stood still, the slowest answered after %.0f ms; %d reads of modules waited, in %d threads; the show skipped %d frames" %
          (cuts, looks, slowest * 1000, len(waited), len({r[0] for r in waited}), skipped), flush=True)
    check(waited, "nothing had to wait for the file of a module: this run shows nothing")
    check(not skipped, "the show skipped %d frames" % skipped)
    own = [row for row in disk.calls(opened) if row[0] == show.child.pid]
    check(not own, "the show's own thread touched files of modules %d times, for up to %d ms" % (len(own), max([r[2] for r in own] or [0]) // 1000))
    check(cuts >= 5 and looks >= 5 and slowest < STALL / 4, "%d cuts, %d looks, the slowest in %.2f s" % (cuts, looks, slowest))
    check(out, "the download or the save was answered while the disk stood still")
    check(all(isinstance(told.get(name), dict) for name in ("download", "save")), "answers: %s" % {k: str(v)[:300] for k, v in told.items()})
    if not bad:
        check(told["download"]["sha256"] == names[back - 1], "another module was sent: %s" % str(told["download"])[:200])
        row = show.row(SECOND)
        check(row["module"]["sha256"] == names[back - 2] and not row.get("issue"), "the script saved meanwhile: %s" % row)
    expect(not bad, "; ".join(bad))
    show.script("script", "run", str(SECOND))
    show.until("it runs", lambda: show.run_state(SECOND) == "waiting")
    show.stop()
    passed("while the files of modules stand still for %g s the show cuts and skips nothing; the undo, the download and the save get theirs afterwards" % STALL)


def fails():
    show, disk = begin("fails")
    show.script("script", "create", "--wasm", module("laps"), str(LAPS), "Laps", "--as-admin")
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    show.script("script", "run", str(LAPS))
    said = lambda: [text for kind, text in show.log_of(LAPS) if kind == "said"]
    show.until("two laps", lambda: len(said()) == 2)
    time.sleep(1.2)
    show.child.send_signal(signal.SIGKILL)
    show.child.wait(10)

    for turn in (1, 2):
        # From before the daemon starts until it stops.
        since = disk.is_now(FAILS, 600)
        show.start()
        row = show.row(LAPS)
        expect(row.get("issue") == "script_module_unread" and not row.get("held"), "start %d with a disk that fails: %s" % (turn, row))
        expect(disk.calls(since), "nothing tried to read a module at start %d" % turn)
        # The project's rows are written anew.
        show.script("script", "edit" if turn > 1 else "create", str(OTHER), *(["text:cut 1"] if turn > 1 else ["Other", "text:cut 2"]), "--as-admin")
        # Another one, for whoever runs a script again gives up what was kept of it.
        show.script("script", "run", str(CUTTER))
        show.until("it fails", lambda: show.run_state(CUTTER) == "faulted")
        words = [text for kind, text in show.ended_log(CUTTER) if kind == "failed"]
        expect(words and "the project folder does not give the file of its module" in words[-1], "why it failed: %s" % show.log_of(CUTTER)[-3:])
        expect(len(said()) == 2, "it said more than two laps: %s" % said())
        show.stop()
    expect(os.path.exists(os.path.join(show.bundle, "assets", digest("laps")[:2], digest("laps"))), "the module of the kept run was cleared away")

    disk.is_now(HEALTHY)
    show.start()
    row = show.row(LAPS)
    expect(row.get("held") and not row.get("issue"), "with a healthy disk the run is not held: %s" % row)
    show.script("script", "resume", str(LAPS), "ticket:" + show.asked("script", "show", str(LAPS))["detail"]["ticket"])
    show.until("the third lap", lambda: "lap 3" in said())
    expect(said()[:3] == ["lap 1", "lap 2", "lap 3"], "laps: %s" % said())
    show.stop()
    passed("a held run whose module two starts could not read comes back at the third, and goes on with lap 3")


def main():
    stands_still()
    fails()


if __name__ == "__main__": judge(main)
