"""See output_load.sh. Usage: output_load.py BIN WORK PORT CONTROL SECONDS"""
import glob, json, os, secrets, shutil, signal, subprocess, sys, time, urllib.request

BIN, WORK, PORT, CONTROL, SECONDS = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], float(sys.argv[5])
W, H, FPS = 1920, 1080, 30
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
CARDS = WORK + "/cards"
daemon, bad, limits = None, [], []


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    if os.path.exists(WORK + "/daemon.log"): print(open(WORK + "/daemon.log", errors="replace").read()[-3000:], file=sys.stderr)
    if daemon and daemon.poll() is None: daemon.kill()
    os._exit(1)


def status():
    r = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % PORT, headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(r, timeout=20) as a: return {d["device"]["id"]: dict(d["device"], refused=d["refused"]) for d in json.loads(a.read())["device_ports"]}


def stats():
    r = subprocess.run([BIN + "/freemix-cli", "remote", CONTROL, "stats", "--json"], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR))
    if r.returncode: fail("stats: " + r.stderr)
    return {x["metric"]: x.get("value") for x in json.loads(r.stdout)["rows"]}


def cpu(pid): return sum(int(x) for x in open("/proc/%d/stat" % pid).read().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK")


def make_cards():
    os.makedirs(CARDS)
    shutil.copy("tools/e2e/decklink_standin.py", CARDS + "/standin"); os.chmod(CARDS + "/standin", 0o755)
    json.dump({"card%d" % k: {"words": "Stand-in %d" % k, "in": False, "color": "black"} for k in range(4)}, open(CARDS + "/cards.json", "w"))
    # Questions go to the stand-in; a playout reads everything and keeps nothing.
    open(CARDS + "/ffmpeg", "w").write('#!/bin/sh\ncase " $* " in *" pipe:3 "*) cat <&3 >/dev/null & exec cat >/dev/null;; *) exec \'%s/standin\' "$@";; esac\n' % CARDS)
    os.chmod(CARDS + "/ffmpeg", 0o755)


def run(kind, count, pixel, program, adapter):
    global daemon
    name = "%s-%d-%s" % (kind, count, pixel); base = "%s/%s" % (WORK, name); bundle = base + ".freemix"; os.makedirs(base)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(bundle + "/project.json")); p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate; p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    json.dump(whole, open(bundle + "/project.json", "w"))
    path = base + "/adapter"
    open(path, "w").write("#!/bin/sh\nexec '%s/%s' --ffmpeg '%s/ffmpeg' \"$@\"\n" % (BIN, adapter, CARDS)); os.chmod(path, 0o755)
    grants = ["--device-adapter", "dl=" + path] if count else []
    for k in range(count): grants += ["--device-output", "%d=dl/card%d/out,%dx%d@%d:%s:audio=2,program" % (k + 1, k, W, H, FPS, pixel)]
    daemon = subprocess.Popen([BIN + "/" + program, "serve", bundle, "--port", str(PORT), "--control-listen", CONTROL, "--native-media", "--record-program", base + "/program.mp4", "--record-on-start", *grants],
                              stdout=open(WORK + "/daemon.log", "ab"), stderr=subprocess.STDOUT, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, HOME=base))
    end = time.monotonic() + 90
    while True:
        try:
            if len([d for d in status().values() if d["state"] == "running" and d["presented"] > 0]) == count: break
        except OSError: pass
        if daemon.poll() is not None: fail("%s: the daemon ended" % name)
        if time.monotonic() > end: fail("%s: the outputs do not run: %r" % (name, status()))
        time.sleep(0.5)
    time.sleep(12)   # the statistics look back ten seconds
    a, s0, c0, t0 = status(), stats(), cpu(daemon.pid), time.monotonic()
    time.sleep(SECONDS)
    b, s1, c1, t1 = status(), stats(), cpu(daemon.pid), time.monotonic()
    span = t1 - t0
    late = s1["show.late"] - s0["show.late"] + s1["show.skipped"] - s0["show.skipped"]
    shown = [(b[k]["presented"] - a[k]["presented"]) / span for k in sorted(b)]
    lost = sum(b[k]["lost"] - a[k]["lost"] + b[k]["refused"] - a[k]["refused"] + b[k]["retries"] - a[k]["retries"] for k in b)
    print("%-22s work p50 %5.2f p99 %5.2f max %5.2f ms; late or skipped %d; show thread %s permille, daemon %.2f cores; cards %s pictures/s, lost %d" % (
        name, *(s1["show.work_" + k] / 1000 for k in ("p50", "p99", "max")), late, s1.get("cpu.show_thread"), (c1 - c0) / span, " ".join("%.2f" % v for v in shown) or "-", lost), flush=True)
    if kind != "old":
        if late: bad.append("%s: %d ticks late or left out" % (name, late))
        # The adapter shows the last picture again for one that is missing, so the rate alone proves nothing.
        if lost or any(v < FPS * 0.98 for v in shown):
            # Four BGRA pictures a tick are 1 GB a second through pipes that the show thread fills. A known limit, not judged.
            (limits if (count, pixel) == (4, "bgra") else bad).append("%s: the cards got %s pictures a second, %d lost" % (name, " ".join("%.2f" % v for v in shown), lost))
    daemon.send_signal(signal.SIGTERM)
    try: daemon.wait(40)
    except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")
    for f in glob.glob(base + "/program*"): os.remove(f)


print("cores", os.cpu_count(), "load", os.getloadavg())
make_cards()
old = [f for f in ("freemixd-old", "freemix-adapter-decklink-old") if os.path.exists(BIN + "/" + f)]
kinds = [("new", "freemixd", "freemix-adapter-decklink")]
if len(old) == 2: kinds = [("old", *old)] + kinds
# Old and new take turns, so that a machine that changes meanwhile changes both.
for kind, program, adapter in kinds:
    run(kind, 0, "none", program, adapter)
for pixel in ("nv12", "bgra"):
    for count in (1, 4):
        for kind, program, adapter in kinds: run(kind, count, pixel, program, adapter)
for line in limits: print("LIMIT " + line)
for line in bad: print("FAIL " + line)
if not bad: print("PASS output_load", flush=True)
sys.stdout.flush(); os._exit(1 if bad else 0)
