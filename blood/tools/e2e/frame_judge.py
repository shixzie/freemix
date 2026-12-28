"""Frame times for wasm_load, wasm_hostile and script_try_daemon. A late or skipped frame fails the check.
The gap covers a minute, so only a new high can be attributed to a shorter measurement. The recorder
samples the show thread every 2 ms to explain failures, including stalls between ticks."""
import atexit, collections, json, os, subprocess, sys, threading, time
from web_cdp import BIN
from wasm_daemon import figures

OTHERS = 0.5            # processors that anybody else may take, on average, while a figure is made
HERTZ = os.sysconf("SC_CLK_TCK")
CALLS = {0: "read", 1: "write", 7: "poll", 18: "pwrite", 20: "writev", 35: "nanosleep", 74: "fsync", 75: "fdatasync", 82: "rename", 202: "futex",
         230: "clock_nanosleep", 232: "epoll_wait", 247: "waitid", 257: "openat", 271: "ppoll", 281: "epoll_pwait"}     # x86-64
if os.uname().machine == "aarch64":
    CALLS = {22: "epoll_pwait", 38: "renameat", 56: "openat", 63: "read", 64: "write", 66: "writev", 68: "pwrite", 73: "ppoll", 82: "fsync", 83: "fdatasync", 95: "waitid",
             98: "futex", 101: "nanosleep", 115: "clock_nanosleep", 276: "renameat2"}
RESTS = ("poll", "ppoll", "nanosleep", "clock_nanosleep", "epoll_wait", "epoll_pwait", "futex")


def fields(path): return open(path).read().rsplit(")", 1)[1].split()


def everybody():
    """Processor time of the whole machine; time that its host took away counts as somebody's."""
    t = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return (t[0] + t[1] + t[2] + t[5] + t[6] + t[7]) / HERTZ, t[7], sum(t)


def ours(show):
    """This process, its children that ended, the daemon and the recorder."""
    t = os.times()
    f = fields("/proc/%d/stat" % show.child.pid)
    total = t.user + t.system + t.children_user + t.children_system + sum(int(x) for x in f[11:15]) / HERTZ
    if show.frames.child.poll() is None: total += sum(int(x) for x in fields("/proc/%d/stat" % show.frames.child.pid)[11:13]) / HERTZ
    return total


class Quiet:
    """How many processors others took between two moments."""
    def __init__(self, show):
        self.show, self.at, self.own = show, time.monotonic(), ours(show)
        self.all, self.stolen, self.ticks = everybody()

    def usage(self):
        used, stolen, ticks = everybody()
        elapsed = time.monotonic() - self.at
        others = max(0.0, (used - self.all - (ours(self.show) - self.own)) / elapsed)
        delta, lost = ticks - self.ticks, stolen - self.stolen
        return others, lost / delta if 0 <= lost <= delta and delta > 0 else None


def record(pid):
    """The recorder's process: a line for each stretch over 20 ms in which the show thread, the daemon's main one, did not rest: its
    start and length, and the time in each call, in ms."""
    base, rows = "/proc/%d/task/%d/" % (pid, pid), []
    def tell():
        if len(rows) > 1 and rows[-1][0] - rows[0][0] > 0.02:
            part = collections.Counter()
            for a, b in zip(rows, rows[1:]): part[a[1]] += (b[0] - a[0]) * 1000
            print(json.dumps(dict(at=rows[0][0], ms=(rows[-1][0] - rows[0][0]) * 1000, calls=part.most_common(4))), flush=True)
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


def words(s): return "%.1f ms: %s" % (s["ms"], ", ".join("%s %.1f" % tuple(c) for c in s["calls"]))


class Frames:
    """The recorder beside a daemon, from here until `end`. `begin` opens a stretch, `verdict` closes it."""
    def __init__(self, show):
        self.show, self.noted = show, []
        show.frames = self
        self.child = subprocess.Popen([sys.executable, "-B", os.path.abspath(__file__), "record", str(show.child.pid)], stdout=subprocess.PIPE, text=True)
        self.reader = threading.Thread(target=lambda: self.noted.extend(json.loads(line) for line in self.child.stdout), daemon=True)
        self.reader.start()
        atexit.register(self.end)

    def begin(self, idle): self.idle, self.quiet, self.at = idle, Quiet(self.show), time.monotonic()

    def verdict(self, what, busy):
        """(state, words): "pass", "fail", or "none" where nothing can be judged. `idle` and `busy` are what pace() gave before and during it."""
        (others, steal), over = self.quiet.usage(), time.monotonic()
        time.sleep(0.2)
        noted, idle = list(self.noted), self.idle
        stretches, before = [s for s in noted if self.at - 0.1 <= s["at"] <= over], [s for s in noted if s["at"] < self.at - 0.1]
        late = busy["show.late"] - idle["show.late"] + busy["show.skipped"] - idle["show.skipped"]
        print("tick idle: " + figures(idle), flush=True)
        print("tick with %s: %s" % (what, figures(busy)), flush=True)
        print("others took %.2f processors; frames late or skipped meanwhile: %d; longest gap in the last minute %.1f ms" % (others, late, busy["show.gap_max"] / 1000), flush=True)
        for s in sorted(stretches, key=lambda s: -s["ms"])[:6]: print("  the show thread did not rest for " + words(s), flush=True)
        if idle["show.late"] or idle["show.skipped"]:
            print("before it, not judged: %d frames late, %d skipped; longest stretch %s" % (idle["show.late"], idle["show.skipped"], words(max(before, key=lambda s: s["ms"])) if before else "none over 20 ms"), flush=True)
        if b".relr.dyn" not in open(os.path.join(BIN, "freemixd"), "rb").read():
            return "none", "this freemixd is a development build, whose frame times say nothing"
        if steal is None: return "none", "CPU steal counters unavailable or inconsistent"
        print("CPU steal: %.2f%%" % (100 * steal), flush=True)
        if steal > 0.03: return "none", "CPU steal exceeded 3%"
        if others > OTHERS: return "none", "this machine was not alone: others took %.2f processors on average, %.1f are allowed" % (others, OTHERS)
        why = "; the show thread's longest stretch: " + (words(max(stretches, key=lambda s: s["ms"])) if stretches else "none over 20 ms")
        half = busy["show.budget"] / 2
        if busy["show.work_p95"] >= half: return "fail", "95 of 100 ticks take less than half a frame" + why
        if busy["show.work_p99"] >= half: return "fail", "99 of 100 ticks must take less than half a frame" + why
        if busy["show.work_max"] >= busy["show.budget"]: return "fail", "the worst tick must fit in a frame" + why
        if late: return "fail", "%d frames late or skipped" % late + why
        gap = busy["show.gap_max"]
        if gap > idle["show.gap_max"] and gap >= 2 * busy["show.budget"]:
            return "fail", "%.1f ms between ticks, two frames or more" % (gap / 1000) + why
        return "pass", "without a late frame"

    def end(self):
        self.child.kill()
        self.child.wait(timeout=5)
        self.reader.join(timeout=5)
        self.child.stdout.close()
        atexit.unregister(self.end)


if __name__ == "__main__": record(int(sys.argv[2]))
