"""Eight endless modules against the frame clock of the real freemixd. Run by wasm_load.sh.

The daemon's figure for the work of a frame leaves out what the show thread does between frames, and shares a long
stand among the frames it then catches up. So late frames are judged too: one process notes every 2 ms in which call the
show thread stands. Late frames fail this script, with one exception by name: while the project's journal waits
for the disk, which it still does on the show thread (the gap of RC-012). Those are counted in the last line. Such a
wait can fall into a tick, so the slowest ticks (p99 and the worst) are judged only without one; 95 of 100 always are. The
processor time that others took on the machine decides whether the figures count."""
import collections, json, os, subprocess, sys, time
from wasm_daemon import CUTTER, SPIN, Show, Watcher, expect, figures, judge, module, pace, passed, tag

OTHERS = 0.5            # processors that anybody else may take, on average, while a figure is made
HERTZ = os.sysconf("SC_CLK_TCK")
CALLS = {0: "read", 1: "write", 7: "poll", 18: "pwrite", 20: "writev", 35: "nanosleep", 74: "fsync", 75: "fdatasync", 82: "rename", 202: "futex",
         230: "clock_nanosleep", 232: "epoll_wait", 247: "waitid", 257: "openat", 271: "ppoll", 281: "epoll_pwait"}     # x86-64
RESTS = ("poll", "ppoll", "nanosleep", "clock_nanosleep", "epoll_wait", "epoll_pwait", "futex")


def fields(path): return open(path).read().rsplit(")", 1)[1].split()


def everybody():
    """Processor time of the whole machine; time that its host took away counts as somebody's."""
    t = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return (t[0] + t[1] + t[2] + t[5] + t[6] + t[7]) / HERTZ


def ours(show):
    """This process, its children that ended, the daemon and the recorder."""
    t = os.times()
    f = fields("/proc/%d/stat" % show.child.pid)
    total = t.user + t.system + t.children_user + t.children_system + sum(int(x) for x in f[11:15]) / HERTZ
    if show.recorder.poll() is None: total += sum(int(x) for x in fields("/proc/%d/stat" % show.recorder.pid)[11:13]) / HERTZ
    return total


class Quiet:
    """How many processors others took between two moments."""
    def __init__(self, show): self.show, self.at, self.all, self.own = show, time.monotonic(), everybody(), ours(show)
    def others(self): return max(0.0, (everybody() - self.all - (ours(self.show) - self.own)) / (time.monotonic() - self.at))


def record(pid):
    """The recorder's process: a line for each stretch over 20 ms in which the show thread, the daemon's main one, did not rest: its
    start and length, the time it waited for the disk to take the journal, and in each call, in ms."""
    base, rows = "/proc/%d/task/%d/" % (pid, pid), []
    def tell():
        if len(rows) > 1 and rows[-1][0] - rows[0][0] > 0.02:
            part = collections.Counter()
            for a, b in zip(rows, rows[1:]): part[a[1]] += (b[0] - a[0]) * 1000
            print(json.dumps(dict(at=rows[0][0], ms=(rows[-1][0] - rows[0][0]) * 1000, journal=sum(v for k, v in part.items() if ".freemix/journal" in k), calls=part.most_common(4))), flush=True)
        rows.clear()
    while True:
        try: call = open(base + "syscall").read().split()
        except OSError: return
        name = "running" if call[0] == "running" else CALLS.get(int(call[0]), "call " + call[0])
        if name in ("fsync", "fdatasync"):
            try: name += " " + "/".join(os.readlink("/proc/%d/fd/%d" % (pid, int(call[1], 16))).split("/")[-3:])
            except OSError: pass
        rows.append((time.monotonic(), name))
        if name in RESTS: tell()
        time.sleep(0.002)


def words(s): return "%.1f ms, %.1f of them in the journal's fsync: %s" % (s["ms"], s["journal"], ", ".join("%s %.1f" % tuple(c) for c in s["calls"]))


def blame(stretches, late, budget, work):
    """Why `late` frames of `budget` ms were late: None if the journal explains them all, or what else held the show. The show then makes
    up for the frames that the journal cost, `work` ms for each: that is the journal's doing too."""
    for s in stretches:
        if s["ms"] - s["journal"] >= budget + s["journal"] / budget * work: return "the show thread was busy for " + words(s)
    held = sum(int(s["ms"] / budget) + 1 for s in stretches if s["journal"] > 0)
    return None if held >= late else "%d frames were late, and the journal explains %d of them" % (late, held)


def main():
    show = Show("load", media=("--sim",))
    show.recorder = subprocess.Popen([sys.executable, "-B", os.path.abspath(__file__), "record", str(show.child.pid)], stdout=subprocess.PIPE, text=True)
    try: measure(show)
    finally: show.recorder.kill()


def measure(show):
    rate = show.status()["frame_rate_num"] / show.status()["frame_rate_den"]
    quiet = Quiet(show)

    # A module that cuts every five frames keeps its time.
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    watcher = Watcher(show)
    show.script("script", "run", str(CUTTER))
    time.sleep(3)
    show.script("script", "stop", str(CUTTER))
    seen = watcher.end()
    cuts = sum(1 for a, b in zip(seen, seen[1:]) if a[1] != b[1])

    for i in range(8): show.script("script", "create", "--wasm", module("spin"), str(SPIN + i), "Spin %d" % i)
    time.sleep(256 / rate + 1.5)
    idle = pace(show, 6)
    watcher = Watcher(show)
    began = time.monotonic()
    for i in range(8): show.script("script", "run", str(SPIN + i))
    end, busy, ended = time.monotonic() + 12, {}, 0
    while time.monotonic() < end:
        for name, value in pace(show, 0.2).items(): busy[name] = max(busy.get(name, 0), value)
        # A loop that ended by its budget starts again, so that eight always run.
        for row in show.asked("scripts")["rows"]:
            if row["script"] >= SPIN and tag(row["run"]) not in ("waiting", "running"):
                show.script("script", "run", str(row["script"]))
                ended += 1
    over = time.monotonic()
    watcher.end()
    others = quiet.others()
    show.stop()
    noted = [json.loads(line) for line in show.recorder.communicate(timeout=20)[0].splitlines()]
    stretches, before = [s for s in noted if began - 0.1 <= s["at"] <= over], [s for s in noted if s["at"] < began - 0.1]
    budget = busy["show.budget"] / 1000
    late = busy["show.late"] - idle["show.late"] + busy["show.skipped"] - idle["show.skipped"]
    print("tick idle: " + figures(idle), flush=True)
    print("tick with eight endless modules: " + figures(busy), flush=True)
    print("others took %.2f processors; frames late or skipped beside the modules: %d" % (others, late), flush=True)
    for s in sorted(stretches, key=lambda s: -s["ms"])[:6]: print("  the show thread did not rest for " + words(s), flush=True)
    if idle["show.late"] or idle["show.skipped"]:
        print("before the modules, not judged: %d frames late, %d skipped; longest stretch %s" % (idle["show.late"], idle["show.skipped"], words(max(before, key=lambda s: s["ms"])) if before else "none over 20 ms"), flush=True)
    if others > OTHERS:
        print("NO VERDICT: this machine was not alone: others took %.2f processors on average, %.1f are allowed" % (others, OTHERS), flush=True)
        sys.exit(75)
    why = "; the show thread's longest stretch: " + (words(max(stretches, key=lambda s: s["ms"])) if stretches else "none over 20 ms")
    expect(cuts >= 3 * rate / 5 * 0.6, "the second client saw only %d cuts in 3 s%s" % (cuts, why))
    expect(ended >= 8, "only %d loops were ended by their budget" % ended)
    expect(busy["show.work_p95"] < busy["show.budget"] / 2, "95 of 100 ticks take less than half a frame" + why)
    if not any(s["journal"] > 0 for s in stretches):
        expect(busy["show.work_p99"] < busy["show.budget"] / 2, "99 of 100 ticks take less than half a frame" + why)
        expect(busy["show.work_max"] < busy["show.budget"], "the worst tick fits in a frame" + why)
    fault = blame(stretches, late, budget, busy["show.work_p50"] / 1000)
    expect(fault is None, "beside the modules %s" % fault)
    passed("a cutter made %d cuts in 3 s at %.4g frames/s" % (cuts, rate))
    passed("eight endless modules cost no frame by computing: worst tick %.2f of %.2f ms, %d loops ended by their budget; slowest read of the second client %.0f ms" % (busy["show.work_max"] / 1000, busy["show.budget"] / 1000, ended, watcher.slowest * 1000))
    if late:
        print("LATE %d frames: %s" % (late, " | ".join(words(s) for s in stretches if s["journal"] > 0)), flush=True)
        passed("with %d late frames from the journal, RC-012" % late)
    else: passed("without a late frame")


if __name__ == "__main__":
    if sys.argv[1:2] == ["record"]: record(int(sys.argv[2]))
    else: judge(main)
