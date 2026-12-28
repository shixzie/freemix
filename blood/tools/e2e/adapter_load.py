"""See adapter_load.sh. Usage: adapter_load.py BIN WORK PORT CONTROL SECONDS"""
import fcntl, glob, json, os, secrets, signal, subprocess, sys, threading, time, urllib.request

BIN, WORK, PORT, CONTROL, SECONDS = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], float(sys.argv[5])
W, H, FPS = 1920, 1080, 30
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
daemon = None


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    if os.path.exists(WORK + "/daemon.log"): print(open(WORK + "/daemon.log", errors="replace").read()[-3000:], file=sys.stderr)
    if daemon and daemon.poll() is None: daemon.kill()
    os._exit(1)


def lacks(text):
    """This machine cannot run the rest. What failed before that stays a failure."""
    for line in bad: print("FAIL " + line)
    print("NEEDS " + text, flush=True)
    if daemon and daemon.poll() is None: daemon.kill()
    os._exit(1 if bad else 77)


def pipes():
    """How many pipes each program of this run holds, its helpers included. A program that loses pipes stands out here."""
    parent, name = {}, {}
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try: text = open("/proc/%s/stat" % pid).read()
        except OSError: continue
        name[int(pid)] = text[text.index("(") + 1:text.rindex(")")]; parent[int(pid)] = int(text.rsplit(")", 1)[1].split()[1])
    ours, held = {os.getpid()}, {}
    while more := {p for p, up in parent.items() if up in ours} - ours: ours |= more
    for pid in ours:
        try: links = {os.readlink(f.path) for f in os.scandir("/proc/%d/fd" % pid) if os.path.islink(f.path)}
        except OSError: continue
        held.setdefault(name.get(pid, "?"), []).append(len([x for x in links if x.startswith("pipe:")]))
    return ", ".join("%s %s" % (n, "+".join(map(str, sorted(c, reverse=True)))) for n, c in sorted(held.items()))


def kernel(name):
    try: return open("/proc/sys/fs/" + name).read().strip()
    except OSError: return "unknown"


def status():
    r = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % PORT, headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(r, timeout=20) as a: whole = json.loads(a.read())
    # By input and not by place in the list.
    rows = {d["device"]["id"]: d["device"] for d in whole["device_ports"]}
    for f in whole.get("inputs", []):
        if f.get("input") in rows and f.get("capture"): rows[f["input"]]["shown"] = f["capture"]["frames"]
    return rows


def stats():
    r = subprocess.run([BIN + "/freemix-cli", "remote", CONTROL, "stats", "--json"], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR))
    if r.returncode: fail("stats: " + r.stderr)
    return {x["metric"]: x.get("value") for x in json.loads(r.stdout)["rows"]}


def cpu(pid): return sum(int(x) for x in open("/proc/%d/stat" % pid).read().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK")


class Camera(threading.Thread):
    """Writes 30 whole pictures a second into a pipe; what the adapter does not take in time is not made up for."""
    def __init__(self, path, size):
        super().__init__(daemon=True); self.path, self.body, self.sent, self.go = path, bytes(size), 0, True
        os.mkfifo(path); self.start()

    def run(self):
        fd = os.open(self.path, os.O_WRONLY)
        try: fcntl.fcntl(fd, 1031, 1 << 20)
        except PermissionError:
            # A smaller pipe would measure how often the adapter is woken and not what it can do.
            lacks("a pipe of 1 MiB for each camera: this account's pipes hold more than /proc/sys/fs/pipe-user-pages-soft (%s pages) allows, or /proc/sys/fs/pipe-max-size (%s bytes) is lower. "
                  "Pipes that the programs of this run hold: %s" % (kernel("pipe-user-pages-soft"), kernel("pipe-max-size"), pipes()))
        at = time.monotonic()
        try:
            while self.go:
                left = memoryview(self.body)
                while left: left = left[os.write(fd, left):]
                self.sent += 1; at = max(at + 1 / FPS, time.monotonic()); time.sleep(max(0, at - time.monotonic()))
        except OSError: pass


def run(name, count, pixel):
    global daemon
    base = "%s/%s" % (WORK, name); bundle = base + ".freemix"; os.makedirs(base)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(bundle + "/project.json")); p, rate = whole["project"], {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate; p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    first, strip = p["inputs"][0], p["input_audio_strips"][0]
    for k in range(count):
        kind = {"Device": {"stable_key": "camera %d" % k, "capture": {"width": W, "height": H, "frame_rate": rate}}}
        p["inputs"].append(dict(json.loads(json.dumps(first)), id={"value": 100 + k}, name="Camera %d" % k, kind=kind))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": 100 + k}))
    if count: p["main_mix"] = {"desired_program": {"value": 100}, "desired_preview": {"value": 101} if count > 1 else first["id"]}
    json.dump(whole, open(bundle + "/project.json", "w"))
    cameras, grants = [], []
    for k in range(count):
        cameras.append(Camera("%s/%d.fifo" % (base, k), {"bgra": W * H * 4, "yuy2": W * H * 2, "nv12": W * H * 3 // 2}[pixel]))
        path = "%s/adapter%d" % (base, k)
        open(path, "w").write("#!/bin/sh\nexec '%s/freemix-adapter-uvc' --source-test '%s%s/%d.fifo' \"$@\"\n" % (BIN, "yuyv:" if pixel == "yuy2" else "", base, k)); os.chmod(path, 0o755)
        grants += ["--allow-capture", str(100 + k), "--device-adapter", "a%d=%s" % (k, path), "--device-input", "%d=a%d/cam/0,%dx%d@%d:%s" % (100 + k, k, W, H, FPS, "bgra" if pixel == "bgra" else "nv12")]
    daemon = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(PORT), "--control-listen", CONTROL, "--native-media", "--record-program", base + "/program.mp4", "--record-on-start", *grants], stdout=open(WORK + "/daemon.log", "ab"),
                              stderr=subprocess.STDOUT, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, HOME=base))
    end = time.monotonic() + 90
    while True:
        try:
            if len([d for d in status().values() if d["state"] == "running" and d["signal"]]) == count: break
        except OSError: pass
        if daemon.poll() is not None: fail("%s: the daemon ended" % name)
        if time.monotonic() > end: fail("%s: the adapters do not run: %r" % (name, status()))
        time.sleep(0.5)
    time.sleep(12)   # the statistics look back ten seconds
    a, s0, sent, c0, t0 = status(), stats(), [c.sent for c in cameras], cpu(daemon.pid), time.monotonic()
    time.sleep(SECONDS)
    b, s1, sent1, c1, t1 = status(), stats(), [c.sent for c in cameras], cpu(daemon.pid), time.monotonic()
    span = t1 - t0
    print("%s: %d inputs %s, %.0f s" % (name, count, pixel, span))
    for k in range(count):
        x, y = a[100 + k], b[100 + k]
        made, shown = (sent1[k] - sent[k]) / span, (y.get("shown", 0) - x.get("shown", 0)) / span
        if shown < FPS * 0.98: bad.append("%s: input %d gave the show %.2f of %.2f pictures a second" % (name, 100 + k, shown, made))
        print("   input %d: the source made %.2f a second, %.2f left the adapter, %.2f were taken by the show, %.2f were passed over, %.2f lost in the adapter; restarts %d, state %s" % (
            100 + k, made, (y["presented"] - x["presented"]) / span, shown, (y["lost"] - x["lost"]) / span, (y["device_dropped"] - x["device_dropped"]) / span, y["retries"] - x["retries"], y["state"]))
    print("   show: " + ", ".join("%s %s" % (k[5:], s1.get(k)) for k in ("show.budget", "show.work_p50", "show.work_p99", "show.work_max", "show.media_p99", "show.used")),
          "; late %d, skipped %d in %d ticks" % (s1["show.late"] - s0["show.late"], s1["show.skipped"] - s0["show.skipped"], span * FPS))
    print("   daemon: %.2f cores, show thread %s permille" % ((c1 - c0) / span, s1.get("cpu.show_thread")), flush=True)
    late = s1["show.late"] - s0["show.late"] + s1["show.skipped"] - s0["show.skipped"]
    if late: bad.append("%s: %d ticks late or left out" % (name, late))
    daemon.send_signal(signal.SIGTERM)
    for c in cameras: c.go = False
    try: daemon.wait(40)
    except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")
    movie = glob.glob(base + "/program*.mp4")
    if not movie: fail("%s: no recording" % name)
    got = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries", "stream=nb_read_packets,duration", "-of", "json", movie[0]], capture_output=True, text=True)
    if got.returncode or got.stderr.strip(): fail("%s: the recording is broken: %s" % (name, got.stderr))
    s = json.loads(got.stdout)["streams"][0]
    print("   recording: %s pictures in %s s" % (s["nb_read_packets"], s["duration"]), flush=True)
    if abs(int(s["nb_read_packets"]) - float(s["duration"]) * FPS) > 1: bad.append("%s: the recording has %s pictures in %s s" % (name, s["nb_read_packets"], s["duration"]))
    for f in glob.glob(base + "/program*"): os.remove(f)


print("cores", os.cpu_count(), "load", os.getloadavg())
bad = []
run("none", 0, "bgra")
for count in [int(n) for n in os.environ.get("ADAPTER_COUNTS", "1 4 8").split()]:
    for pixel in os.environ.get("ADAPTER_PIXELS", "nv12 yuy2 bgra").split(): run("%d-%s" % (count, pixel), count, pixel)
for line in bad: print("FAIL " + line)
if not bad: print("PASS adapter_load", flush=True)
sys.stdout.flush(); os._exit(1 if bad else 0)
