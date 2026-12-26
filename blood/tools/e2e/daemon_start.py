"""Starts freemixd again and again on a busy machine and keeps what a slow start was doing. See daemon_start.sh."""
import glob, os, shutil, signal, subprocess, sys, threading, time
sys.argv, given = sys.argv[:1], sys.argv[1:]
from rtc_lib import Studio, WORK
import sip_lib as S

STARTS, HANDS, LIMIT = int(given[0]), int(given[1]), float(given[2])
KINDS = ("plain", "calls", "deaf registrar", "deaf registrar, TCP")
lock, slow, times, colds, turn = threading.Lock(), [], [], [], iter(range(STARTS))
heard, mute = [], []


def state(pid):
    """The process, its children and what each thread waits for."""
    out = []
    for p in glob.glob("/proc/[0-9]*"):
        try:
            parent = int(open(p + "/stat").read().rsplit(")", 1)[1].split()[1])
            if int(p[6:]) != pid and parent != pid:
                continue
            out.append("%s parent %d: %s" % (p[6:], parent, open(p + "/cmdline").read().replace("\0", " ")[:160]))
            for t in sorted(glob.glob(p + "/task/*")):
                out.append("   thread %s: %s in %s, call %s" % (t.split("/")[-1], open(t + "/stat").read().rsplit(")", 1)[1].split()[0], open(t + "/wchan").read(), open(t + "/syscall").read().strip()))
            out += ["   file %s -> %s" % (f.split("/")[-1], os.readlink(f)) for f in sorted(glob.glob(p + "/fd/*"))]
        except (OSError, IndexError):
            pass
    return "\n".join(out)


def hand(k):
    kinds = {}
    for kind in KINDS:
        more = []
        if kind != "plain":
            more = ["--sip-listen", "127.0.0.1:%d" % S.free_port(20)]
        if "deaf" in kind:
            # Nobody ever answers at this address (RFC 5737).
            more += ["--sip-allow", "192.0.2.0/24", "--sip-registrar", "100@192.0.2.1:5060" + (",tcp" if "TCP" in kind else "")]
        with lock:
            one = Studio("start-%d-%d" % (k, len(kinds)), [5, 6], extra=more, rtc=None)
            env = open("/proc/%d/environ" % one.child.pid, "rb").read()
            one.stop()
        place = one.bundle
        shutil.rmtree(place + ".saved", ignore_errors=True)
        shutil.copytree(place, place + ".saved")
        kinds[kind] = (one.child.args, dict(e.split("=", 1) for e in env.decode().split("\0") if "=" in e), place)
    while True:
        with lock:
            n = next(turn, None)
        if n is None or len(slow) >= 5:
            return
        kind = KINDS[n % 4]
        words, env, place = kinds[kind]
        shutil.rmtree(place)
        shutil.copytree(place + ".saved", place)
        if n // 4 % 2:
            for old in glob.glob(place.rsplit(".", 1)[0] + ".state*"):  # a new certificate authority too
                shutil.rmtree(old, ignore_errors=True)
        base = "%s/n%d" % (WORK, n)
        cold = n // 16 % 4 == 0
        if cold:  # as after an installation: a new file, none of it in memory
            fresh = base + ".freemixd"
            shutil.copy2(words[0], fresh)
            fd = os.open(fresh, os.O_RDONLY)
            os.fsync(fd)
            os.posix_fadvise(fd, 0, 0, os.POSIX_FADV_DONTNEED)
            os.close(fd)
            words = [fresh] + words[1:]
        traced = n // 8 % 2 == 1
        with open(base + ".log", "wb") as log:
            asked = time.monotonic()
            child = subprocess.Popen((["strace", "-f", "-tt", "-s", "80", "-o", base + ".trace"] if traced else []) + words, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, start_new_session=True)
        seen = None
        while True:
            took = time.monotonic() - asked
            text = open(base + ".log", errors="replace").read()
            if "serving HTTPS" in text or child.poll() is not None:
                break
            if took > LIMIT and seen is None:
                seen = state(child.pid)
                for p in glob.glob("/proc/[0-9]*/stat") if traced else ():
                    try:
                        if int(open(p).read().rsplit(")", 1)[1].split()[1]) == child.pid:
                            seen += "\n" + state(int(p.split("/")[2]))
                    except (OSError, IndexError):
                        pass
            if took > 60:
                break
            time.sleep(0.01)
        # The daemon looks at its sound path within its first second and says when a stage hands nothing on.
        listened = n // 4 % 4 == 1 and child.poll() is None and "serving HTTPS" in text
        if listened:
            time.sleep(1.5)
            text = open(base + ".log", errors="replace").read()
        with lock:
            if listened:
                heard.append(n)
                if "no sound passes" in text:
                    mute.append(n)
                    print("MUTE start %d (%s): %s" % (n, kind, [l for l in text.splitlines() if "sound passes" in l]), flush=True)
            times.append(took)
            colds.append(took) if cold else None
            if seen or child.poll() is not None or took > 60:
                slow.append(n)
                print("SLOW start %d (%s, traced %s, cold %s): %.1f s, ended %s\n%s\n--- its words\n%s" % (n, kind, traced, cold, took, child.poll(), seen, text[-1500:]), flush=True)
                if traced:
                    print("--- the pauses of its trace", flush=True)
                    subprocess.run(["sh", "-c", "tail -n 60 %s.trace | cut -c1-220" % base])
        for sign, wait in ((signal.SIGTERM, 20), (signal.SIGKILL, 5)):
            try:
                os.killpg(child.pid, sign)
                child.wait(wait)
                break
            except (ProcessLookupError, subprocess.TimeoutExpired):
                pass
        for f in glob.glob(base + ".*"):
            os.remove(f)


busy = [subprocess.Popen(["sh", "-c", "while :; do :; done"]) for _ in range(2 * os.cpu_count())]
try:
    hands = [threading.Thread(target=hand, args=(k,)) for k in range(HANDS)]
    for t in hands: t.start()
    for t in hands: t.join()
finally:
    for b in busy: b.kill()
times.sort()
if times:
    print("info %d starts, %d at once, %d busy loops on %d cores: middle %.2f s, 99 of 100 within %.2f s, longest %.2f s" % (len(times), HANDS, len(busy), os.cpu_count(), times[len(times) // 2], times[len(times) * 99 // 100], times[-1]))
if colds:
    print("info %d of them with a new program file that was not in memory: longest %.2f s" % (len(colds), max(colds)))
good = len(times) == STARTS and not slow and not mute and (heard or STARTS < 32)
print("info %d of them ran for a second and a half more: %d said that no sound passes a stage" % (len(heard), len(mute)))
print(("PASS" if good else "FAIL") + " daemon_start: %d of %d starts, %d slower than %g s" % (len(times), STARTS, len(slow), LIMIT))
sys.exit(not good)
