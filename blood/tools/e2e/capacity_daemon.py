"""The runs behind capacity_daemon.sh."""
import json, os, secrets, signal, socket, subprocess, sys, time

BIN, WORK = sys.argv[1], sys.argv[2]
CORES = os.cpu_count()
ENV = dict(os.environ, HOME=WORK, FREEMIX_OPERATOR_TOKEN=secrets.token_hex(24), FREEMIX_VIEWER_TOKEN=secrets.token_hex(24))
ENV["FREEMIX_CONTROL_TOKEN"] = ENV["FREEMIX_OPERATOR_TOKEN"]


def port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def busy():
    """Cores free over two seconds, from the kernel and not from the daemon."""
    def read():
        v = list(map(int, open("/proc/stat").readline().split()[1:9]))
        return sum(v), v[3] + v[4]
    a = read()
    time.sleep(2)
    b = read()
    return (b[1] - a[1]) / max(1, b[0] - a[0]) * CORES


def encoders(daemon):
    """Processor seconds so far of each FFmpeg that the daemon started, by its number."""
    out = {}
    for n in filter(str.isdigit, os.listdir("/proc")):
        try:
            name, rest = open("/proc/%s/stat" % n).read().split("(", 1)[1].rsplit(")", 1)
        except OSError:
            continue
        v = rest.split()
        if name.startswith("ffmpeg") and int(v[1]) == daemon:
            out[n] = (int(v[11]) + int(v[12])) / os.sysconf("SC_CLK_TCK")
    return out


def case(name, hogs):
    d = "%s/cap%d" % (WORK, hogs)
    os.makedirs(d)
    show = d + "/s.freemix"
    subprocess.run([BIN + "/freemixd", "serve", show, "--port", str(port()), "--once"], env=ENV, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    with open(show + "/project.json") as f:
        doc = json.load(f)
    rate = {"num": 60, "den": 1}
    doc["project"]["settings"]["frame_rate"] = rate
    doc["project"]["settings"]["video"].update(dims={"width": 1920, "height": 1080}, rate=rate)
    with open(show + "/project.json", "w") as f:
        json.dump(doc, f)
    control = "127.0.0.1:%d" % port()
    log = open(d + "/log", "w")
    p = subprocess.Popen([BIN + "/freemixd", "serve", show, "--port", str(port()), "--control-listen", control, "--native-media",
                          "--record-program", d + "/a.mp4", "--record-program-2", d + "/b.mp4"], env=ENV, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    loads = []

    def ask(*words):
        r = subprocess.run([BIN + "/freemix-cli", "remote", control, *words], env=ENV, capture_output=True, text=True, timeout=30)
        if r.returncode:
            raise RuntimeError("%s: %s %s" % (words, r.stderr, open(d + "/log").read()[-600:]))
        return json.loads(r.stdout) if "--json" in words else None

    def look():
        got = ask("stats", "--json")
        rows = {r["metric"]: r.get("value") for r in got["rows"]}
        return got, rows["show.skipped"] or 0

    try:
        for n in range(100):
            try:
                look()
                break
            except RuntimeError:
                if p.poll() is not None or n == 99:
                    raise
                time.sleep(0.3)
        loads = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(hogs)]
        ask("record", "start", "1", "--wait")
        time.sleep(12)
        answers = []
        for _ in range(4):
            answers.append(look()[0])
            time.sleep(5)
        free = busy()
        before, skipped = look()
        first = encoders(p.pid)
        answers.append(before)
        ask("record", "start", "2", "--wait")
        time.sleep(12)
        paces, dropped, began, start = [], 0, time.monotonic(), encoders(p.pid)
        for _ in range(4):
            got, now = look()
            paces.append([e["pace"] for e in got["encoders"]])
            dropped += sum(e["dropped"] for e in got["encoders"])
            time.sleep(5)
        spent = time.monotonic() - began
        cost = sum(v - start.get(n, 0) for n, v in encoders(p.pid).items() if n not in first) / spent
        lost = look()[1] - skipped
        said = {(a["extra"]["answer"], a["extra"]["reason"]) for a in answers}
        x = before["extra"]
        kept = lost == 0 and dropped == 0 and not any("Behind" in row or "behind" in row for row in paces)
        print("%s: said %s; estimate %s, idle by the daemon %s, by the kernel %.1f cores; the second encode took %.2f cores and %s "
              "(skipped %d, dropped %d, paces %s)" % (name, sorted(said), x["cost_permille"], x["idle_permille"], free, cost,
              "kept up" if kept else "did NOT keep up", lost, dropped, paces), flush=True)
        words = {str(a).lower() for a, _ in said}
        return "yes" in words, kept
    finally:
        for h in loads:
            h.kill()
            h.wait()
        p.send_signal(signal.SIGTERM)
        try:
            p.wait(40)
        except subprocess.TimeoutExpired:
            p.kill()


print("cores:", CORES, "load before:", os.getloadavg(), flush=True)
good, yes = True, 0
for name, hogs in (("free machine", 0), ("half of it busy", CORES // 2), ("all but five cores busy", CORES - 5), ("all but two cores busy", CORES - 2), ("overloaded", CORES * 2)):
    said_yes, kept = case(name, hogs)
    yes += said_yes
    if said_yes and not kept:
        print("FAIL", name, ": the daemon said yes and it did not fit")
        good = False
if not yes:
    print("FAIL no case was answered with yes, so nothing was judged")
sys.exit(0 if good and yes else 1)
