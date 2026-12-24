"""The runs behind recorder_load.sh. Linux only."""
import threading, array, concurrent.futures as pool, glob, itertools, json, math, os, re, signal, socket
import subprocess, sys, time, urllib.request

DAEMON, WORK, RUNS, CASES = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4:]
CPUS = sorted(os.sched_getaffinity(0))
FPS, TONE = 30, 997
number = itertools.count(1)
TOKEN = "operator-" * 5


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


def media(port):
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % port, headers={"Authorization": "Bearer " + TOKEN})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def bundle(d, env):
    """A show whose Program is moving bars with a tone."""
    subprocess.run([DAEMON, "serve", d + "/s.freemix", "--port", str(free_port()), "--once"], env=env, check=True,
                   stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
    path = d + "/s.freemix/project.json"
    with open(path) as f:
        doc = json.load(f)
    for row in doc["project"]["inputs"]:
        if "Simulated" in row["kind"]:
            row["kind"]["Simulated"]["audio"] = {"Sine": {"frequency_hz": TONE}}
    with open(path, "w") as f:
        json.dump(doc, f)


def tone_breaks(path):
    """(samples, places where the tone is no longer one unbroken sine). A sine obeys
    s[n+1] + s[n-1] = 2 cos(w) s[n], so one lost or added sample shows."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:a:0", "-af", "pan=mono|c0=c0", "-f", "f32le", "-"],
                         capture_output=True, check=True).stdout
    s = array.array("f", raw)
    k = 2 * math.cos(2 * math.pi * TONE / 48000)
    loud = max(map(abs, s[:48000]), default=0)
    if loud < 0.001:
        return len(s), -1
    limit, last, breaks = loud * 0.01, -9999, 0
    for n in range(1, len(s) - 1):
        if abs(s[n + 1] + s[n - 1] - k * s[n]) > limit:
            if n - last > 480:
                breaks += 1
            last = n
    return len(s), breaks


def probe(path):
    r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-show_entries", "stream=codec_type,nb_read_packets,duration",
                        "-of", "json", path], capture_output=True, text=True)
    if r.returncode or r.stderr.strip():
        return None
    out = {}
    for s in json.loads(r.stdout)["streams"]:
        out[s["codec_type"]] = (int(s["nb_read_packets"]), float(s["duration"]))
    return out


def run(cpus, seconds, extra=(), nice=0, hog=0):
    """One daemon that records a WAV beside its file. -> dict of findings"""
    n = next(number)
    d = "%s/load%d-%d" % (WORK, os.getpid(), n)
    os.makedirs(d + "/home", 0o700)
    os.mkdir(d + "/rec")
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
    bundle(d, env)
    port = free_port()
    mine = [CPUS[(n * cpus + i) % len(CPUS)] for i in range(cpus)]

    def before():
        os.sched_setaffinity(0, mine)
        os.nice(nice)

    hogs = [subprocess.Popen([sys.executable, "-c", "while True: pass"], preexec_fn=lambda: os.sched_setaffinity(0, mine)) for _ in range(hog)]
    log = open(d + "/log", "w")
    args = [a.replace("@", d) for a in extra]
    p = subprocess.Popen([DAEMON, "serve", d + "/s.freemix", "--port", str(port), "--native-media", "--record-program", d + "/rec/a.mp4",
                          "--record-wav", "--record-on-start"] + args, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env, preexec_fn=before)
    polls, states = [], set()
    ready = time.time() + 30
    end = None
    while p.poll() is None and (end is None or time.time() < end):
        try:
            a = time.time()
            got = media(port)["destinations"]
            b = time.time()
            if got and got[0]["accepted"] > 0:
                polls.append((a, b, got[0]["accepted"]))
                end = end or b + seconds
            for g in got:
                states.add(g["state"])
        except OSError:
            if time.time() > ready:
                break
        time.sleep(0.1)
    for h in hogs:
        h.kill()
        h.wait()
    ended = p.poll()
    p.send_signal(signal.SIGTERM)
    stopped = time.time()
    try:
        code = p.wait(40)
    except subprocess.TimeoutExpired:
        p.kill()
        code = "hung"
    drain = time.time() - stopped
    text = open(d + "/log").read()
    said = {int(i): int(c) for i, c in re.findall(r"recorder (\d): (\d+) frames recorded", text)}
    lost = {(k, int(i)): (int(r), int(q), int(x)) for k, i, r, q, x in re.findall(r"(recorder|stream) (\d+): could not keep up: (\d+) pictures repeated, (\d+) of them silent, (\d+) ticks lost", text)}
    bad = []
    if code != 0 or ended is not None:
        bad.append("exit %s %s" % (code, [l for l in text.splitlines() if "recorder" in l][-2:]))
    # Between two looks at the running show the recorder must have taken as many ticks as time has passed.
    drift = 0
    if len(polls) > 1:
        (a0, b0, c0), (a1, b1, c1) = polls[0], polls[-1]
        low, high = (a1 - b0) * FPS, (b1 - a0) * FPS
        drift = max(0, low - (c1 - c0), (c1 - c0) - high)
        if drift > 1.01:
            bad.append("took %d ticks in %.1f to %.1f frame times" % (c1 - c0, low, high))
    breaks, files = 0, 0
    for slot, stem in ((1, "a"), (2, "b")):
        movies = sorted(glob.glob(d + "/rec/%s*.mp4" % stem))
        if slot == 2 and not movies:
            continue
        frames = 0
        for m in movies:
            files += 1
            got = probe(m)
            if not got or "video" not in got or "audio" not in got:
                bad.append("%s is not whole" % os.path.basename(m))
                continue
            count, length = got["video"]
            frames += count
            if abs(length - count / FPS) > 0.002 or abs(got["audio"][1] - length) > 0.05:
                bad.append("%s: %d frames, video %.3f s, audio %.3f s" % (os.path.basename(m), count, length, got["audio"][1]))
            samples, cuts = tone_breaks(m[:-4] + ".wav")
            if samples != count * 48000 // FPS:
                bad.append("%s: %d samples for %d frames" % (os.path.basename(m), samples, count))
            breaks += abs(cuts)
        if frames != said.get(slot):
            bad.append("recorder %d: the files have %d frames, the daemon says %s" % (slot, frames, said.get(slot)))
    # Nothing was mixed for a tick the show itself skipped. That is the only silence there may be.
    if breaks and not any(v[1] for v in lost.values()):
        bad.append("the tone breaks %d times" % breaks)
    return dict(bad=bad, frames=said.get(1, 0), lost=lost, drain=drain, files=files, drift=drift, states=states, dir=d)


def report(name, rows, want_none_lost=False, may_skip=False):
    ok = 0
    for r in rows:
        if want_none_lost and r["lost"]:
            r["bad"].append("lost %s" % r["lost"])
        if not may_skip and any(v[1] for v in r["lost"].values()):
            r["bad"].append("the show skipped ticks")
        ok += not r["bad"]
        if r["bad"]:
            print("  FAILED", name, r["dir"].rsplit("/", 1)[1], "; ".join(r["bad"])[:500], flush=True)
    held = sorted(sum(v[0] for v in r["lost"].values()) for r in rows)
    quiet = sum(v[1] for r in rows for v in r["lost"].values())
    gone = sum(v[2] for r in rows for v in r["lost"].values())
    print("| %s | %d | %d | %d | %d / %d | %d | %d | %d | %.2f | %.1f |" % (
        name, len(rows), ok, sum(r["frames"] for r in rows), held[len(held) // 2], held[-1], quiet, gone, sum(r["files"] for r in rows),
        max(r["drift"] for r in rows), max(r["drain"] for r in rows)), flush=True)
    return ok == len(rows)


def crowd(cpus):
    with pool.ThreadPoolExecutor(3) as three:
        return list(three.map(lambda _: run(cpus, 5), range(RUNS)))


print("| case | runs | whole | frames | repeated, median / worst | skipped by the show | ticks lost | files | clock drift, frames | slowest stop, s |")
print("|---|---|---|---|---|---|---|---|---|---|", flush=True)
good = True
for case in CASES:
    if case == "healthy":
        good &= report("one daemon, 10 cores, 30 s", [run(min(10, len(CPUS)), 30)], True)
        good &= report("one daemon, every core", [run(len(CPUS), 8) for _ in range(5)], True)
    elif case.startswith("crowded"):
        cores = int(case[7:])
        good &= report("three daemons, %d cores each" % cores, crowd(cores))
    elif case == "both":
        good &= report("both recorders, 8 cores", [run(8, 6, ["--record-program-2", "@/rec/b.mp4"]) for _ in range(5)], True)
    elif case == "starved":
        good &= report("one core", [run(1, 10) for _ in range(5)])
        good &= report("one core, nice 10", [run(1, 10, nice=10) for _ in range(3)])
        good &= report("one core shared with a busy program", [run(1, 20, hog=1) for _ in range(3)])
        good &= report("one core shared, nice 5", [run(1, 20, nice=5, hog=1) for _ in range(3)], may_skip=True)
    else:
        sys.exit("unknown case " + case)
sys.exit(0 if good else 1)
