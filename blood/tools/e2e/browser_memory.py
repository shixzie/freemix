"""The cases of browser_memory.sh."""
import os, re, signal, sys, time
from program_film import whole_film

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from browser_show import *
from browser_hostile import Pace, script

MIB = 1 << 20
TOTAL = int(open(UNIT + "/memory.max").read()) // MIB
GREEDY = "const s=`const k=[];setInterval(()=>{const a=new Uint8Array(3e7);for(let i=0;i<a.length;i+=4096)a[i]=1;k.push(a)},60)`;setTimeout(()=>{for(let i=0;i<4;i++)new Worker(URL.createObjectURL(new Blob([s])))},2500)"
# It moves all the time, so that a picture that stands is seen.
CALM = "<!doctype html><style>body{margin:0;background:#0000ff}i{position:absolute;top:400px;width:200px;height:200px;background:#fff;animation:m 2s linear infinite}@keyframes m{to{transform:translateX(1700px)}}</style><i></i>"


def number(path, word=None):
    try:
        text = open(path).read()
    except OSError:
        return 0
    if word:
        return next((int(l.split()[1]) for l in text.splitlines() if l.split()[0] == word), 0)
    return int(text) if text.strip().isdigit() else 0


def recorded(path):
    """(pictures, longest step in pictures, seconds) of a recording"""
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path], capture_output=True, text=True)
    t = sorted(float(x.strip(",")) for x in r.stdout.split() if x.strip(",") not in ("", "N/A"))
    steps = [round((b - a) * 30, 2) for a, b in zip(t, t[1:])]
    return len(t), max(steps or [0]), (t[-1] - t[0]) if t else 0


def storm(name, greedy, *words):
    pages = Pages({"/say": "ok", "/calm": CALM, "/greedy": script(GREEDY)})
    calm = 3
    where = {calm: pages.url("/calm"), **{n: pages.url("/greedy") for n in greedy}}
    group, take = UNIT + "/pages", "%s/%s.mp4" % (WORK, name)
    # systemd makes the group of a service anew at every start.
    if os.path.isdir(group):
        for folder in [os.path.join(group, x) for x in os.listdir(group) if x.startswith("input-")] + [group, UNIT + "/freemixd"]:
            os.rmdir(folder)
        with open(UNIT + "/cgroup.subtree_control", "w") as f:
            f.write("-memory")
    d = Daemon(bundle(name, where), where, "--record-program", take, *words)
    try:
        said = d.text()
        check("%s: freemixd says nothing of a soft limit" % name, "no hard memory limit" not in said, said[-300:])
        together = number(group + "/memory.max") // MIB
        check("%s: all pages together may take half of this machine" % name, together == TOTAL // 2, "%d of %d MiB" % (together, TOTAL))
        check("%s: freemixd itself is not in a page's group" % name, open("/proc/%d/cgroup" % d.p.pid).read().strip().endswith("/unit/freemixd"))
        check("%s: the calm page runs" % name, d.live(calm), d.feed(calm))
        each = number(group + "/input-%d/memory.max" % calm) // MIB
        # A start that failed and was made again before the page went on air is told, not judged here.
        tries = d.feed(calm).get("reconnects", 0)
        note(name + "_calm_page_start_retries", tries)
        d.cut(calm)
        time.sleep(1)
        d.do("/api/record/start")
        pace, begun, faults, most, most_one, show, swapped = Pace(d), time.monotonic(), {n: set() for n in greedy}, 0, 0, 0, 0
        while time.monotonic() - begun < 40:
            for row in (d.ask("/api/media/status") or {}).get("inputs", []):
                if row["input"] in faults and row.get("fault"):
                    faults[row["input"]].add(row["fault"])
            most = max(most, number(group + "/memory.current"))
            most_one = max([most_one] + [number(group + "/input-%d/memory.current" % n) for n in where])
            show = max(show, number(UNIT + "/freemixd/memory.current"))
            swapped = max(swapped, number(group + "/memory.swap.current"))
            time.sleep(0.05)
        spent = time.monotonic() - begun
        d.do("/api/record/stop")
        pace.judge(begun, name)
        starts = {n: d.feed(n).get("reconnects", 0) for n in greedy}
        kills = number(group + "/memory.events", "oom_kill")
        note(name + "_limits_mib", "machine=%d,together=%d,each=%d" % (TOTAL, together, each))
        note(name + "_most_mib", "together=%d,one=%d,show=%d" % (most // MIB, most_one // MIB, show // MIB))
        note(name + "_starts_again", ",".join(map(str, starts.values())))
        check("%s: every greedy page was ended, and says page_memory" % name, all("page_memory" in f for f in faults.values()) and min(starts.values()) >= 1, (faults, starts))
        check("%s: nothing else is given as the reason" % name, all(f <= {"page_memory"} for f in faults.values()), faults)
        # The kernel may go over memory.max for a moment: each processor charges up to 64 pages at once.
        spare = (os.cpu_count() or 1) * 64 * os.sysconf("SC_PAGE_SIZE")
        over = max(most_one - each * MIB, most - together * MIB, 0)
        note(name + "_most_over_kib", over // 1024)
        check("%s: no page got past its limit, nor all of them past theirs" % name, over <= spare, "%d KiB over, %d allowed; %s MiB" % (over // 1024, spare // 1024, (most_one // MIB, each, most // MIB, together)))
        check("%s: nothing was swapped" % name, swapped == 0, swapped)
        check("%s: the kernel ended pages only" % name, number(UNIT + "/freemixd/memory.events", "oom_kill") == 0 and number(UNIT + "/memory.events.local", "oom") == 0 and kills > 0, kills)
        check("%s: the page on air never stopped" % name, d.feed(calm).get("state") == "playing" and d.feed(calm).get("reconnects") == tries, d.feed(calm))
        check("%s: the picture on air is its picture" % name, near(d.pixel(960, 100), (0, 0, 255)), d.pixel(960, 100))
        # What the operator sees of it: the list and the statistics name the page, the number of new starts and the reason.
        code, listed, err = d.cli("remote", "127.0.0.1:%d" % d.control, "browser", "list")
        rows = {n: next((l for l in listed.splitlines() if l.startswith("input %d " % n)), "") for n in where}
        check("%s: browser list says how often and why each page was started again" % name, code == 0 and all(
            re.search(r" restarts=[1-9]\d* last-fault=page_memory \(It used more memory", rows[n]) for n in greedy), (code, rows, err))
        told = until(lambda: (lambda out: out if all(re.search(r"input\.page_starts_again\[%d\.page_memory\] [1-9]" % n, out) for n in greedy) else None)(
            d.cli("remote", "127.0.0.1:%d" % d.control, "stats")[1]), 10, 0.5)
        check("%s: so do the statistics" % name, bool(told), [l for l in d.cli("remote", "127.0.0.1:%d" % d.control, "stats")[1].splitlines() if "page_starts" in l])
        until(lambda: os.path.exists(take), 20)
        time.sleep(2)
        got = [recorded(whole_film(take))]
        note(name + "_recording", "pictures=%d,longest_step=%.2f,seconds=%.1f,wall=%.1f" % (*got[0], spent))
        check("%s: the recording has no gap" % name, got[0][0] and got[0][1] <= 1.1 and abs(got[0][2] - spent) < 1.5, (got, spent))
        check("%s: SIGTERM ends the daemon" % name, d.stop() == 0)
        check("%s: nothing is left in the pages' groups" % name, until(lambda: number(group + "/cgroup.events", "populated") == 0, 5))
    except Exception:
        print(d.text()[-2000:])
        raise
    finally:
        d.stop(signal.SIGKILL, 5)


CASES = {
    # Each page meets its own limit.
    "own": lambda: storm("own", [4, 5, 6]),
    # The operator allows each more than there is, so the limit for all of them has to do it.
    "together": lambda: storm("together", [4, 5, 6], "--browser-memory", "2048"),
}
if __name__ == "__main__":
    chosen = [c for c in os.environ.get("BROWSER_CASES", "").split(",") if c] or list(CASES)
    for name in chosen:
        CASES[name]()
    finish()
