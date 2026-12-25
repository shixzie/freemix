"""The runs behind studio_stop.sh. Linux only: it reads /proc."""
import collections, concurrent.futures as pool, glob, itertools, json, os, random, shutil
import signal as S, statistics, subprocess, sys, time

BIN, WORK, RUNS, JOBS = sys.argv[1], sys.argv[2], int(sys.argv[3]), int(sys.argv[4])
GRACE_S = 25  # STUDIO_STOP_GRACE_MS
CPUS = sorted(os.sched_getaffinity(0))
number = itertools.count(1)
random.seed(11)

MODES = {
    "generated": lambda d: [],
    "recording": lambda d: ["--native-media", "--record-program", d + "/rec/a.mp4", "--record-on-start"],
}
# What ends the session, and whether the daemon is meant to finish its work.
CASES = ["window closed", "INT", "TERM", "HUP", "Ctrl-C in the terminal", "TERM twice", "during startup",
         "daemon frozen", "daemon killed meanwhile"]
SPOILED = ("daemon frozen", "daemon killed meanwhile")


def table():
    """pid -> (parent, start time, state, command)"""
    out = {}
    for path in glob.glob("/proc/[0-9]*/stat"):
        try:
            with open(path) as f:
                text = f.read()
            with open(path[:-4] + "cmdline", "rb") as f:
                words = f.read()
        except OSError:
            continue
        rest = text[text.rindex(")") + 2:].split()
        out[int(path.split("/")[2])] = (int(rest[1]), rest[19], rest[0], words)
    return out


def below(root):
    t, found, look = table(), {}, [root]
    while look:
        at = look.pop()
        for pid, (parent, start, _, _) in t.items():
            if parent == at and pid not in found:
                found[pid] = start
                look.append(pid)
    return found


def left_over(children, directory):
    end = time.time() + 3
    while True:
        t = table()
        left = {p for p, start in children.items() if p in t and t[p][1] == start and t[p][2] != "Z"}
        left |= {p for p, row in t.items() if directory.encode() + b"/" in row[3]}
        if not left or time.time() > end:
            return sorted(left)
        time.sleep(0.05)


def read(path):
    with open(path, errors="replace") as f:
        return f.read()


def judge(d):
    """Recordings made, and those that do not decode without a complaint."""
    made, bad = 0, []
    for path in glob.glob(d + "/rec/*.mp4"):
        made += 1
        r = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-f", "null", "-"], capture_output=True, text=True, timeout=120)
        if r.returncode or r.stderr.strip():
            bad.append(r.stderr.strip()[:160] or "exit %d" % r.returncode)
    return made, bad


def new_show(d):
    show = d + "/s.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", show, "--name", "Stop"], check=True, capture_output=True, cwd=d,
                   env={"PATH": os.environ["PATH"], "HOME": d + "/home"})
    with open(show + "/project.json") as f:
        p = json.load(f)
    # Small, so that the unoptimized build keeps up.
    p["project"]["settings"]["video"]["dims"].update(width=640, height=360)
    with open(show + "/project.json", "w") as f:
        json.dump(p, f)
    return show


def daemon_of(studio):
    for pid, (parent, _, _, words) in table().items():
        if parent == studio and words.split(b"\0")[0].endswith(b"/freemixd"):
            return pid
    return None


def run(mode, case):
    n = next(number)
    d = "%s/run%d" % (WORK, n)
    for sub in ("", "/rec", "/home"):
        os.mkdir(d + sub, 0o700)
    show = new_show(d)
    mine = [CPUS[(n * 4 + i) % len(CPUS)] for i in range(4)]
    out = open(d + "/log", "w")
    p = subprocess.Popen([BIN + "/freemix-rejoin-probe", show, BIN + "/freemixd", d + "/keys"] + MODES[mode](d), cwd=d,
                         stdin=subprocess.PIPE, stdout=out, stderr=out, start_new_session=True,
                         preexec_fn=lambda: os.sched_setaffinity(0, mine),
                         env={"PATH": os.environ["PATH"], "HOME": d + "/home", "LANG": "C.UTF-8"})
    out.close()
    note = ""
    if case == "during startup":
        time.sleep(random.uniform(0, 1.2))
    else:
        end = time.time() + 40
        while "READY joined=" not in read(d + "/log") and p.poll() is None and time.time() < end:
            time.sleep(0.05)
        if "READY joined=" not in read(d + "/log"):
            note = "never ready"
        time.sleep(1.5 if mode == "recording" else 0.3)
    children, daemon = below(p.pid), daemon_of(p.pid)
    if case != "during startup" and not daemon:
        note = note or "no daemon"
    begin = time.time()
    if case == "daemon frozen" and daemon:
        os.kill(daemon, S.SIGSTOP)
    if case in ("window closed",) + SPOILED:
        p.stdin.write(b"\n")
        p.stdin.flush()
        if case == "daemon killed meanwhile" and daemon:
            time.sleep(random.uniform(0, 0.1))
            try:
                os.kill(daemon, S.SIGKILL)
            except ProcessLookupError:
                pass
    elif case == "Ctrl-C in the terminal":
        # The terminal signals its whole foreground group; the daemon has a group of its own.
        os.killpg(p.pid, S.SIGINT)
    else:
        first = {"INT": S.SIGINT, "HUP": S.SIGHUP, "during startup": random.choice([S.SIGINT, S.SIGTERM, S.SIGHUP])}.get(case, S.SIGTERM)
        p.send_signal(first)
        if case == "TERM twice":
            time.sleep(0.03)
            p.send_signal(S.SIGTERM)
    try:
        code = p.wait(GRACE_S + 15)
    except subprocess.TimeoutExpired:
        code = "HUNG"
        p.kill()
        p.wait()
    took = time.time() - begin
    left = left_over(children, d)
    for pid in left:
        try:
            os.kill(pid, S.SIGKILL)
        except ProcessLookupError:
            pass
    text = read(d + "/log")
    made, bad = judge(d)
    if case in SPOILED:
        # The daemon could not finish. Studio has to say so, and never in good time to a frozen one.
        early = case == "daemon killed meanwhile" and code == 0 and "CLOSED clean=true" in text
        ok = early or (code == 1 and ("did not respond and was ended" in text or "did not shut down cleanly" in text))
        ok = ok and (case != "daemon frozen" or GRACE_S - 1 < took < GRACE_S + 5)
    else:
        # After a signal the probe has no window to return to and ends with 1. A daemon that ended
        # in any other way than with 0 is always told.
        # Another process may take a port that Studio chose before its daemon has it. Then Studio starts
        # the daemon again, which is right; what counts is what comes after readiness.
        late = text[text.index("READY joined="):] if "READY joined=" in text else text
        lost_port = late is text and "could not bind" in text
        ok = "did not" not in late and ("ended (" not in late or lost_port)
        if case == "window closed":
            ok = ok and code == 0 and "CLOSED clean=true" in text
        elif case == "during startup":
            ok = ok and code != "HUNG"
        else:
            ok = ok and code == 1
        ok = ok and not bad
        if mode == "recording" and case != "during startup" and made != 1:
            note = note or "%d recordings" % made
    ok = ok and not left and not note
    if not ok:
        print("  FAILED", mode, "|", case, "|", code, "%.1f s" % took, note, "left", left, "bad", bad, "|", text[-600:].replace("\n", " / "), flush=True)
    shutil.rmtree(d, ignore_errors=True)
    return code, took, len(left), made, len(bad), ok


good = True
print("| show | what happens | runs | exit codes of Studio | median s | worst s | recordings | not whole | processes left |\n|---|---|---|---|---|---|---|---|---|")
with pool.ThreadPoolExecutor(JOBS) as workers:
    for mode in MODES:
        for case in CASES:
            runs = max(2, RUNS // 5) if case == "daemon frozen" else RUNS
            got = list(workers.map(lambda _: run(mode, case), range(runs)))
            codes = collections.Counter(str(g[0]) for g in got)
            good &= all(g[5] for g in got)
            print("| %s | %s | %d | %s | %.2f | %.2f | %d | %d | %d |" % (
                mode, case, runs, " ".join("%s:%d" % c for c in sorted(codes.items())), statistics.median(g[1] for g in got),
                max(g[1] for g in got), sum(g[3] for g in got), sum(g[4] for g in got), sum(g[2] for g in got)), flush=True)
sys.exit(0 if good else 1)
