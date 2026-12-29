"""The runs behind daemon_stop.sh. Linux only: it reads /proc."""
import threading, collections, concurrent.futures as pool, glob, itertools, os, random, secrets, shutil
import signal, socket, statistics, subprocess, sys, time, urllib.request

BIN, WORK, DAEMON, RUNS, JOBS = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), int(sys.argv[5])
S = signal
ASKING = (S.SIGINT, S.SIGTERM, S.SIGHUP)
HANG_S = int(os.environ.get("STOP_HANG_S", "30"))
FOLLOW_S = int(os.environ.get("STOP_FOLLOW_S", "30"))
# A child of ours ends when it is asked. One that does not is killed PROC_ORPHAN_GONE_MS (3 s) after the daemon, with
# its guard, and a restarted daemon counts on that after one second more (HLS_LEFT_MS).
OBEYS_S, GONE_S = 2, 4
CPUS = sorted(os.sched_getaffinity(0))
number = itertools.count(1)
random.seed(7)


# Below the kernel's own range (from 32768), so no outgoing connection takes one between
# this look and the daemon's bind, and never the same one twice.
PORTS_LOCK = threading.Lock()
PORTS = iter(range(20000 + os.getpid() % 6000, 32000))


def free_port():
    with PORTS_LOCK:
        for port in PORTS:
            with socket.socket() as s:
                try:
                    s.bind(("127.0.0.1", port))
                    return port
                except OSError:
                    continue
    raise RuntimeError("no free port")


def table():
    """pid -> (parent, start time, state, process group)"""
    out = {}
    for path in glob.glob("/proc/[0-9]*/stat"):
        try:
            with open(path) as f:
                text = f.read()
        except OSError:
            continue
        rest = text[text.rindex(")") + 2:].split()
        out[int(path.split("/")[2])] = (int(rest[1]), rest[19], rest[0], int(rest[2]))
    return out


def below(root):
    t = table()
    found, look = {}, [root]
    while look:
        at = look.pop()
        for pid, (parent, start, _, _) in t.items():
            if parent == at and pid not in found:
                found[pid] = start
                look.append(pid)
    return found


def left_over(children, directory):
    """How many children were there OBEYS_S after the daemon, with any process naming the run's directory; how many of all
    were there after GONE_S; how many after FOLLOW_S; and of how many nobody knows whether they were there at OBEYS_S. A guard removes what a child leaves and holds nothing itself, so it
    has until GONE_S. Prints when each of them ended: one that ends by itself was slow, one that stays is a fault however
    busy the computer is."""
    began, late, guards = time.time(), {}, {p for p in children if cleans(p)}
    before, looked, unseen, tools = {}, 0, 0, set()
    while True:
        # The time first: what the table has was there then, however long the reading takes.
        now, t = time.time() - began, table()
        here = {p: start for p, start in children.items() if p in t and t[p][1] == start and t[p][2] != "Z"}
        # What a guard has started since then is in its group.
        started = {p: row[1] for p, row in t.items() if row[3] in guards and row[2] != "Z" and p not in children}
        tools.update(p for p in started if p not in tools and helps(p, t, guards))
        here.update(started)
        for path in glob.glob("/proc/[0-9]*/cmdline"):
            pid = int(path.split("/")[2])
            try:
                with open(path, "rb") as f:
                    if pid in t and directory.encode() + b"/" in f.read():
                        here[pid] = t[pid][1]
            except OSError:
                pass
        if looked < OBEYS_S <= now:
            # On a busy computer a look can take a second, and nobody knows when these ended.
            for pid in set(before) - set(here) - guards - tools:
                done = time.time() - began
                if done - OBEYS_S > 0.2:
                    unseen += 1
                    print("  NOT SEEN whether %d ended in time: it was there after %.1f s and gone after %.1f s" % (pid, looked, done), flush=True)
        before, looked = here, now
        if now >= OBEYS_S:
            for pid, start in here.items():
                if (pid, start) not in late:
                    late[pid, start] = [name_of(pid, t), None, cleans(pid) or pid in tools, now]
                late[pid, start][3] = now
        for (pid, start), row in late.items():
            if row[1] is None and here.get(pid) != start:
                row[1] = now
                if row[3] >= GONE_S or not row[2]:
                    print("  %s was slow: %s ended %.1f s after the daemon" % ("a guard" if row[2] else "a child", row[0], now), flush=True)
        slow = sum(not row[2] for row in late.values())
        over = sum(row[3] >= GONE_S for row in late.values())
        if not here:
            return slow, over, 0, unseen
        if now >= FOLLOW_S:
            for pid in here:
                print("  A CHILD STAYS: %s is still there %.0f s after the daemon, state %s" % (name_of(pid, t), now, t[pid][2]), flush=True)
            return slow, over, len(here), unseen
        time.sleep(0.05 if now < GONE_S else 0.2)


def words_of(pid, what):
    try:
        with open("/proc/%d/%s" % (pid, what), "rb") as f:
            return f.read().split(b"\0")
    except OSError:
        return []


def cleans(pid):
    """A guard, or the search for what an ended child left (pkgs/process/posix.blood)."""
    return words_of(pid, "cmdline")[3:4] == [b"freemix-guard"]


def helps(pid, t, guards):
    """A tool that a guard started: in its group, and without the mark of a child."""
    return t[pid][3] in guards and not any(w.startswith(b"FREEMIX_CHILD=") for w in words_of(pid, "environ"))


def name_of(pid, t):
    """Its whole command line, its parent and its age: programs of ours may start with the same words."""
    parent, start = t[pid][:2]
    with open("/proc/uptime") as f:
        age = float(f.read().split()[0]) - int(start) / os.sysconf("SC_CLK_TCK")
    try:
        with open("/proc/%d/cmdline" % pid, "rb") as f:
            words = f.read().replace(b"\0", b" ").decode(errors="replace").strip()
    except OSError:
        words = ""
    return "%d (parent %d, %.1f s old: %s)" % (pid, parent, age, words or "?")


def judge(directory):
    """(recordings, those ffprobe refuses or that hold no picture)"""
    files = [f for f in glob.glob(directory + "/rec/**/*", recursive=True) if os.path.isfile(f)]
    media = [f for f in files if ".mp4" in f]
    bad = 0
    for f in media:
        r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries",
                            "stream=nb_read_packets", "-of", "csv=p=0", f], capture_output=True, text=True)
        packets = r.stdout.strip().split(",")[0]
        if r.returncode or r.stderr.strip() or not packets.isdigit() or int(packets) == 0 or not f.endswith(".mp4"):
            bad += 1
            print("  bad recording", os.path.basename(f), r.stderr.strip()[:160], packets, flush=True)
    return len(media), bad


MODES = {
    "plain": lambda d: [],
    "recording": lambda d: ["--native-media", "--record-program", d + "/rec/a.mp4", "--record-on-start"],
    "replay": lambda d: ["--native-media", "--allow-replay", "1", "--replay-dir", d + "/store",
                         "--replay-export-dir", d + "/exp", "--replay-max-mib", "512"],
    "children": lambda d: ["--native-media", "--record-program", d + "/rec/a.mp4", "--record-program-2",
                           d + "/rec/b.mp4", "--record-wav", "--record-on-start"],
}
CASES = ["INT", "TERM", "HUP", "ignored by parent", "double", "during startup"]
ONLY = [c.strip() for c in os.environ.get("STOP_CASES", ",".join(CASES)).split(",")]
if set(ONLY) - set(CASES):
    sys.exit("STOP_CASES: %s; there is %s" % (", ".join(sorted(set(ONLY) - set(CASES))), ", ".join(CASES)))


def run(mode, case):
    n = next(number)
    d = "%s/run%d" % (WORK, n)
    for sub in ("", "/rec", "/exp", "/home"):
        os.mkdir(d + sub, 0o700)
    port = free_port()
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32), FREEMIX_VIEWER_TOKEN=secrets.token_hex(32))
    ignore = case == "ignored by parent"

    # Four cores each, so that the runs do not disturb one another. A recorder
    # whose queue still overflows ends its file early and the daemon exits 1.
    mine = [CPUS[(n * 4 + i) % len(CPUS)] for i in range(4)]

    def before():
        os.sched_setaffinity(0, mine)
        for s in ASKING:
            S.signal(s, S.SIG_IGN if ignore else S.SIG_DFL)

    log = open(d + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", d + "/s.freemix", "--port", str(port)] + MODES[mode](d),
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, preexec_fn=before)
    note, children = "", {}
    if case == "during startup":
        time.sleep(random.uniform(0, 0.4))
    else:
        for _ in range(300):
            if p.poll() is not None:
                break
            try:
                q = urllib.request.Request("http://127.0.0.1:%d/api/status" % port,
                                           headers={"Authorization": "Bearer " + env["FREEMIX_OPERATOR_TOKEN"]})
                urllib.request.urlopen(q, timeout=2).read()
                break
            except OSError:
                time.sleep(0.05)
        time.sleep(1.5 if mode in ("recording", "children") else 0.3)
    children = below(p.pid)
    if mode in ("recording", "children") and case != "during startup" and not children:
        note = "no child ran"
    if case == "ignored by parent":
        # nohup: a SIGHUP stays ignored, and the others still stop the show.
        p.send_signal(S.SIGHUP)
        time.sleep(0.3)
        if p.poll() is not None:
            note = "SIGHUP was not ignored"
    begin = time.time()
    first = {"INT": S.SIGINT, "HUP": S.SIGHUP, "ignored by parent": random.choice([S.SIGINT, S.SIGTERM]),
             "during startup": random.choice(ASKING)}.get(case, S.SIGTERM)
    p.send_signal(first)
    if case == "double":
        time.sleep(0.05)
        p.send_signal(random.choice([S.SIGINT, S.SIGTERM]))
    try:
        code = p.wait(HANG_S)
    except subprocess.TimeoutExpired:
        code = "HUNG"
        p.kill()
        p.wait()
    took = time.time() - begin
    log.close()
    left, over, stays, unseen = left_over(children, d)
    made, bad = judge(d) if case != "double" else (0, 0)
    text = open(d + "/log").read()
    early = case == "during startup" and code in [-s for s in ASKING] and not text
    expected = code == 0 or early or (case == "double" and code in (-S.SIGINT, -S.SIGTERM))
    if mode in ("recording", "children") and case not in ("double", "during startup") and made == 0:
        note = "no recording"
    ok = expected and not left and not over and not bad and not note
    if not ok:
        print("  FAILED", mode, case, code, note, "left", left, "past the fixed time", over, "for good", stays, "bad", bad, "|", text[-420:].replace("\n", " / "), flush=True)
    shutil.rmtree(d, ignore_errors=True)
    return code, took, left, made, bad, ok, stays, over, unseen


def small(name, args, first):
    """The other executables. The two hosts keep nothing, so ending at once is right."""
    def before():
        for s in ASKING:
            S.signal(s, S.SIG_DFL)

    p = subprocess.Popen([BIN + "/" + name] + args, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                         preexec_fn=before)
    time.sleep(0.15)
    children, begin = below(p.pid), time.time()
    if p.poll() is not None:
        return "ended early %s" % p.returncode, 0, 1, 0, 0, 0
    p.send_signal(first)
    try:
        code = p.wait(HANG_S)
    except subprocess.TimeoutExpired:
        code = "HUNG"
        p.kill()
        p.wait()
    return (code, time.time() - begin) + left_over(children, "/nonexistent-run")


good, unseen = True, 0
print("| mode | signal | runs | exit codes | hung | median s | worst s | recordings | bad | children after %d s | any after %d s | after %d s |\n|---|---|---|---|---|---|---|---|---|---|---|---|" % (OBEYS_S, GONE_S, FOLLOW_S))
with pool.ThreadPoolExecutor(JOBS) as workers, pool.ThreadPoolExecutor(max(1, min(3, len(CPUS) // 8))) as heavy:
    for mode in os.environ.get("STOP_MODES", " ".join(MODES)).split():
        for case in (c for c in CASES if c in ONLY):
            # More real-time encoders at once than the machine can feed end their
            # recordings early, which is a different fault.
            some = heavy if mode in ("recording", "children") else workers
            got = list(some.map(lambda _: run(mode, case), range(RUNS)))
            codes = collections.Counter(str(g[0]) for g in got)
            times = [g[1] for g in got]
            good &= all(g[5] for g in got)
            unseen += sum(g[8] > 0 for g in got)
            print("| %s | %s | %d | %s | %d | %.2f | %.2f | %d | %d | %d | %d | %d |" % (
                mode, case, RUNS, " ".join("%s:%d" % c for c in sorted(codes.items())), codes["HUNG"],
                statistics.median(times), max(times), sum(g[3] for g in got), sum(g[4] for g in got), sum(g[2] for g in got), sum(g[7] for g in got), sum(g[6] for g in got)), flush=True)
    token = WORK + "/node-token"
    with open(token, "w") as f:
        f.write(secrets.token_hex(32))
    os.chmod(token, 0o600)
    camera = WORK + "/camera"
    shutil.copy("tools/e2e/relay_camera.py", camera)
    os.chmod(camera, 0o755)
    others = {"freemix-dsp-host": [], "freemix-plugin-host": ["--mode", "native"],
              "freemix-capture-node": ["relay", "--studio", "127.0.0.1:%d" % free_port(), "--trust-loopback",
                                       "--token-file", token, "--node-id", "edit",
                                       "--camera-helper", camera, "--camera", "av:video:uid:Synthetic-1"]}
    if "STOP_CASES" in os.environ:
        others = {}   # those are cases of the daemon
    for name, args in others.items():
        if not os.access(BIN + "/" + name, os.X_OK):
            print("SKIP %s is not built" % name)
            continue
        for s in ASKING:
            got = list(workers.map(lambda _: small(name, args, s), range(RUNS)))
            codes = collections.Counter(str(g[0]) for g in got)
            wanted = "0" if name == "freemix-capture-node" else str(-s)
            good &= set(codes) == {wanted} and not any(g[2] or g[3] for g in got)
            unseen += sum(g[5] > 0 for g in got)
            print("| %s | %s | %d | %s | %d | %.2f | %.2f | - | - | %d | %d | %d |" % (
                name, s.name, RUNS, " ".join("%s:%d" % c for c in sorted(codes.items())), codes["HUNG"],
                statistics.median(g[1] for g in got), max(g[1] for g in got), sum(g[2] for g in got), sum(g[3] for g in got), sum(g[4] for g in got)), flush=True)
if good and unseen:
    print("NO VERDICT: the computer was too busy to see whether every child of %d runs had ended after %d s; nothing else failed" % (unseen, OBEYS_S))
sys.exit(1 if not good else 75 if unseen else 0)
