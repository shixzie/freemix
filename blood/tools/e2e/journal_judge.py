"""Kills the journal probe, breaks its disk and checks what is left.

usage: journal_judge.py crash|errors|order|race PROBE WORK
"""
import collections, json, os, random, re, resource, shutil, signal, subprocess, sys, threading, time

MODE, PROBE, WORK = sys.argv[1:4]
CADENCE = "3"
COUNT = 900
totals = collections.Counter()
anomalies = []
lock = threading.Lock()


def note(**counts):
    with lock:
        totals.update(counts)


def anomaly(where, text):
    with lock:
        anomalies.append("%s: %s" % (where, text))


def probe(*args):
    done = subprocess.run([PROBE, *map(str, args)], capture_output=True, text=True, timeout=120)
    return done.stdout.splitlines()


def whole_lines(data):
    """Only a line with its newline was fully written."""
    return data.decode()[: data.rfind(b"\n") + 1].splitlines()


ALLOWED = re.compile(r"^(project\.json|\.writer\.lock|journal/journal\.log|journal/journal_progress|autosave/[^/.][^/]*\.json|assets/.*)$")


def stray(root):
    found = []
    for folder, _, names in os.walk(root):
        for name in names:
            path = os.path.relpath(os.path.join(folder, name), root)
            if not ALLOWED.match(path):
                found.append(path)
    return found


def shape(root):
    """What the kill left on the disk, read without the product's code."""
    def read(name):
        try:
            with open(os.path.join(root, name), "rb") as f:
                return f.read()
        except FileNotFoundError:
            return b""
    journal, manifest = read("journal/journal.log"), read("project.json")
    first = re.search(rb'"sequence":(\d+)', journal)
    applied = re.search(rb'"applied_sequence":\s*(\d+)', manifest)
    return {
        "torn": bool(journal) and not journal.endswith(b"\n"),
        "between": bool(first and applied) and int(applied[1]) > int(first[1]),
        "stray": stray(root),
    }


def judge(where, ran, root, base, seed):
    """The durability contract, from the probe's own lines before the kill."""
    acts = collections.Counter(int(l.split()[1]) for l in ran if l.startswith("ACT "))
    answered = [l.split() for l in ran if l[:4] in ("ACK ", "NAK ")]
    m = len(answered)
    if [int(a[1]) for a in answered] != list(range(m)):
        return anomaly(where, "answers out of order")
    out = probe("verify", root, base, seed, m + 3, CADENCE)
    if not out or any(l.startswith(("ERR", "TORN")) for l in out):
        return anomaly(where, "verify: %s" % (out[-3:],))
    prefix = next((l.split() for l in out if l.startswith("PREFIX ")), None)
    if not prefix or int(prefix[1]) > m + 1 or int(prefix[2]) < m:
        anomaly(where, "state %s but %d answered" % (prefix, m))
    if out[-1] != "REOPENED true":
        anomaly(where, "reopen: %s" % out[-1])
    again = {int(l.split()[1]): l.split()[2:] for l in out if l.startswith("AGAIN ")}
    for a in answered:
        n = int(a[1])
        got = again.get(n)
        if got is None:
            anomaly(where, "%d was not asked again" % n)
        elif a[0] == "ACK":
            if got != ["stored", "same", *a[3:]]:
                anomaly(where, "%d answered %s, then %s" % (n, a[3:], got))
            else:
                note(acknowledged=1)
        elif got[1] != "same":
            anomaly(where, "refused %d changed the show later" % n)
    for l in out:
        if l.startswith("ACT "):
            acts[int(l.split()[1])] += 1
        if l.startswith("ONCE "):
            _, n, once, matches = l.split()
            if once != "true" or matches != "true":
                anomaly(where, "in flight %s: once=%s matches=%s" % (n, once, matches))
            note(applied_after=1)
    if any(count > 1 for count in acts.values()):
        anomaly(where, "an action ran twice: %s" % acts)
    flight = again.get(m)
    if flight and flight[0] == "stored":
        note(in_flight_unknown_action=1) if flight[2] == "unavailable" else note(in_flight_was_durable=1)
    left = stray(root)
    if left:
        anomaly(where, "stray files after recovery: %s" % left[:4])


def fresh(name):
    root = os.path.join(WORK, name + ".freemix")
    if probe("init", root) != ["INIT"]:
        raise SystemExit("cannot create %s" % root)
    return root


def copy(root, name):
    base = os.path.join(WORK, name + "-base.freemix")
    shutil.rmtree(base, ignore_errors=True)
    shutil.copytree(root, base)
    return base


def killed(root, seed, delay, log):
    with open(log, "wb") as out:
        child = subprocess.Popen([PROBE, "run", root, str(seed), str(COUNT), CADENCE], stdout=out)
        time.sleep(delay)
        child.send_signal(signal.SIGKILL)
        dead = child.wait() == -signal.SIGKILL
        note(killed=1) if dead else note(ended_first=1)
    with open(log, "rb") as f:
        return whole_lines(f.read()), dead


def lane(number, rounds):
    """One bundle lives through every round of its lane."""
    pick = random.Random(number)
    root = fresh("lane%d" % number)
    kills = r = 0
    while kills < rounds:
        r += 1
        seed = number * 100_000 + r
        base = copy(root, "lane%d" % number)
        ran, dead = killed(root, seed, pick.uniform(0.0, 0.6), os.path.join(WORK, "lane%d.log" % number))
        kills += dead
        left = shape(root)
        note(rounds=1, torn_tail=left["torn"], between_the_renames=left["between"], stage_left=bool(left["stray"]),
             before_start=not any(l.startswith("START") for l in ran))
        where = "lane %d round %d" % (number, r)
        for l in ran:
            if l.startswith("ERR"): anomaly(where, "error on a healthy disk: " + l)
        if not dead and (not ran or ran[-1] != "END"): anomaly(where, "ended early: %s" % ran[-1:])
        judge(where, ran, root, base, seed)
    size = sum(os.path.getsize(os.path.join(d, n)) for d, _, names in os.walk(root) for n in names)
    with lock:
        print("lane %d: %d kills of one bundle, %d files, %d bytes" % (
            number, rounds, sum(len(names) for _, _, names in os.walk(root)), size))


def crash():
    lanes = [threading.Thread(target=lane, args=(i, 100)) for i in range(1, 5)]
    for t in lanes: t.start()
    for t in lanes: t.join()


def failing(where, root, base, seed, ran):
    errors = [l for l in ran if l.startswith("ERR ")]
    if not errors:
        note(disk_never_failed=1)
    for l in errors:
        # "Unknown" is right only while the authority itself is in doubt.
        if "navailable" not in l and not ("OutcomeUnknown" in l and "uncertain=true" in l):
            anomaly(where, "untyped error %s" % l)
    note(rounds=1, torn_tail=shape(root)["torn"], errors=len(errors), fenced="uncertain=true" in "".join(errors))
    judge(where, ran, root, base, seed)


def traced(root, seed, count, inject, log=None):
    line = ["strace", "-f", "-qq", "-o", log or "/dev/null"]
    line += ["-e", "trace=" + inject.split(":")[0], "-e", "inject=" + inject]
    done = subprocess.run(line + [PROBE, "run", root, str(seed), str(count), CADENCE], stdout=subprocess.PIPE, timeout=300)
    return whole_lines(done.stdout)


def errors():
    pick = random.Random(7)
    disk = os.path.join(WORK, "disk")
    os.mkdir(disk)
    for r in range(40):
        subprocess.run(["mount", "-t", "tmpfs", "-o", "size=1m", "tmpfs", disk], check=True)
        try:
            root = os.path.join(disk, "full.freemix")
            assert probe("init", root) == ["INIT"]
            base = copy(root, "full")
            free = os.statvfs(disk).f_bavail * 4096
            ballast = os.path.join(disk, "ballast")
            with open(ballast, "wb") as f:
                f.write(b"\0" * max(0, free - pick.randrange(1, 60) * 4096))
            ran = probe("run", root, r, COUNT, CADENCE)
            os.remove(ballast)
            failing("full disk %d" % r, root, base, r, ran)
        finally:
            subprocess.run(["umount", disk], check=True)
    report("full disk (ENOSPC on a 1 MiB tmpfs)")
    for r in range(20):
        root = fresh("limit%d" % r)
        base = copy(root, "limit")
        limit = os.path.getsize(root + "/project.json") + pick.randrange(-2000, 40_000)
        def small(limit=limit):
            signal.signal(signal.SIGXFSZ, signal.SIG_IGN)
            resource.setrlimit(resource.RLIMIT_FSIZE, (limit, limit))
        done = subprocess.run([PROBE, "run", root, str(r), "150", CADENCE], stdout=subprocess.PIPE, preexec_fn=small, restore_signals=False)
        failing("file limit %d" % r, root, base, r, whole_lines(done.stdout))
        shutil.rmtree(root)
    report("file size limit (EFBIG)")
    calls = ["fsync:error=EIO", "renameat:error=EIO", "pwrite64:error=ENOSPC", "write:error=ENOSPC"]
    for r in range(80):
        root = fresh("eio%d" % r)
        base = copy(root, "eio")
        call = calls[r % len(calls)]
        # One failure, or from there on every one.
        when = "%d%s" % (pick.randrange(1, 60), pick.choice(["", "+"]))
        ran = traced(root, r, 40, "%s:when=%s" % (call, when))
        failing("%s when=%s" % (call, when), root, base, r, ran)
        shutil.rmtree(root)
    report("failing system calls (EIO and ENOSPC from strace)")
    names = ["fsync", "renameat", "pwrite64", "write", "openat"]
    for name in names:
        for when in range(1, 41):
            root = fresh("at")
            base = copy(root, "at")
            ran = traced(root, when, 14, "%s:signal=KILL:when=%d" % (name, when))
            left = shape(root)
            note(rounds=1, torn_tail=left["torn"], between_the_renames=left["between"], stage_left=bool(left["stray"]),
                 killed=not any(l in ("END", "STOP") for l in ran))
            judge("kill at %s %d" % (name, when), ran, root, base, when)
            shutil.rmtree(root)
    report("killed at an exact system call")


def order():
    root = fresh("order")
    log = os.path.join(WORK, "trace")
    calls = "openat,write,pwrite64,fsync,fdatasync,rename,renameat,renameat2,unlink,unlinkat,ftruncate,link,linkat,mkdir,mkdirat"
    for part, count in (("first", 45), ("second", 5)):
        done = subprocess.run(["strace", "-f", "-y", "-qq", "-s", "60", "-e", "trace=" + calls, "-o", log,
                               PROBE, "run", root, "11" if part == "first" else "12", str(count), CADENCE], stdout=subprocess.PIPE)
        assert whole_lines(done.stdout)[-1] == "END"
        with open(log) as f:
            events = [l.split(None, 1)[1].rstrip("\n") for l in f]
        ordered(part, events, root)
    report("order of system calls")


def ordered(part, events, root):
    dirty, pending, made, journal_synced = {}, {}, {}, False
    seen = collections.Counter()
    where = "order (%s run)" % part
    short = lambda text: text.replace(root, "R")
    for i, e in enumerate(events):
        if " = -1 " in e:
            continue
        call = e.split("(", 1)[0]
        path = (re.search(r"\(\d+<([^>]*)>", e) or [None, ""])[1]
        names = re.findall(r'"([^"]*)"', e)
        inside = path.startswith(root)
        if call in ("write", "pwrite64") and inside:
            dirty[path] = i
        elif call in ("fsync", "fdatasync"):
            dirty.pop(path, None)
            pending.pop(path, None)
            made.pop(path, None)
            if path.endswith("/journal.log"): journal_synced = True
        elif call == "openat" and "O_CREAT" in e and names and names[0].startswith(root) and ".writer.lock" not in names[0]:
            seen["created"] += 1
        elif call.startswith("rename") and names and names[-1].startswith(root):
            seen["renames"] += 1
            if names[0] in dirty: anomaly(where, "renamed before fsync: %s" % short(e))
            if pending: anomaly(where, "a rename while an earlier one is not durable: %s" % short(e))
            pending[os.path.dirname(names[-1])] = i
            dirty.pop(names[0], None)
            if names[-1].endswith("/journal.log"): journal_synced = True
        elif call.startswith("mkdir") and names and names[0].startswith(root):
            made[os.path.dirname(names[0])] = i
        elif call == "write" and "(1<" in e:
            word = names[0].split(" ")[0] if names else ""
            seen[word] += 1
            if word in ("ACK", "ACT", "START") and (dirty or pending or made):
                anomaly(where, "%s before it is durable: dirty %s, folders %s" % (names[0][:12], [short(p) for p in dirty], [short(p) for p in [*pending, *made]]))
            if word in ("ACK", "ACT") and not journal_synced:
                anomaly(where, "%s without a journal sync" % names[0][:12])
            if word == "START" and part == "second" and not journal_synced:
                anomaly(where, "the recovered journal is trusted without a sync")
            if word in ("ACK", "ACT", "NAK"): journal_synced = False
    print("%s: %s" % (where, dict(seen)))
    if part == "first":
        marks = [i for i, e in enumerate(events) if "write(1<" in e]
        act = next((i for i in marks if '"ACT ' in events[i]), None)
        third = [i for i in marks if '"ACK ' in events[i]]
        for title, a, b in (("a journal append", third[0], third[1]), ("an append with a checkpoint", third[1], third[2]),
                            ("a reservation, the action and its result", max(i for i in marks if i < act), next(i for i in marks if i > act))):
            print("--- %s" % title)
            for e in events[a + 1:b + 1]:
                if root in e or "write(1<" in e: print("  " + short(e)[:190])


def race():
    root = fresh("race")
    names = 300
    writers = [subprocess.Popen([PROBE, "race", root, w, str(names)], stdout=subprocess.PIPE, text=True) for w in "abcd"]
    said = {w: [l.split(" ", 2) for l in p.communicate()[0].splitlines()] for w, p in zip("abcd", writers)}
    for n in range(1, names + 1):
        won = [w for w in said if said[w][n - 1][2] == "won"]
        other = [said[w][n - 1][2] for w in said if said[w][n - 1][2] not in ("won", "lost")]
        with open("%s/assets/luts/%d.cube" % (root, n)) as f: holds = f.read()
        note(names=1, contested=1)
        if len(won) != 1 or other or 'TITLE "%s"' % won[0] not in holds or not holds.endswith("1 1 1\n"):
            anomaly("name %d" % n, "won by %s, errors %s, holds %r" % (won, other[:1], holds[:12]))
    left = [n for n in os.listdir(root + "/assets/luts") if not re.fullmatch(r"\d+\.cube", n)]
    if left: anomaly("race", "left over: %s" % left[:3])
    report("four processes store different files under the same names")


def report(title):
    print("== %s" % title)
    print("   " + ", ".join("%s=%d" % (k, v) for k, v in totals.items()))
    print("   anomalies=%d" % len(anomalies))
    kinds = collections.defaultdict(list)
    for a in anomalies: kinds[re.sub(r"[0-9a-f]{16}|\d+", "#", a.split(": ", 1)[1])[:60]].append(a)
    for same in list(kinds.values())[:12]: print("   ! %d like: %s" % (len(same), same[0][:600]))
    report.bad += len(anomalies)
    totals.clear()
    anomalies.clear()
    sys.stdout.flush()


report.bad = 0
{"crash": crash, "errors": errors, "order": order, "race": race}[MODE]()
if MODE == "crash": report("killed at a random time")
sys.exit(1 if report.bad else 0)
