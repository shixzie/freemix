"""One round of ladder_daemon.sh. Linux only."""
import functools, http.server, json, os, re, signal, socket, subprocess, sys, threading, time, urllib.request
from urllib.parse import urljoin
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))   # started with -I or -P
from program_film import whole_film

DAEMON, WORK, SECONDS = sys.argv[1], sys.argv[2], int(sys.argv[3])
TOKEN = "operator-" * 5
RUNGS = ["audio:96", "854x480:1200", "1280x720:3000", "1920x1080:6000"]
HZ = os.sysconf("SC_CLK_TCK")
bad = []


def check(ok, text):
    if not ok:
        bad.append(text)


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def media(port):
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % port, headers={"Authorization": "Bearer " + TOKEN})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def encoders():
    """pid -> ("480"..., processor seconds) of the ladder's FFmpegs, by their output size."""
    out = {}
    for name in os.listdir("/proc"):
        if not name.isdigit():
            continue
        try:
            with open("/proc/%s/cmdline" % name, "rb") as f:
                args = f.read().decode("utf-8", "replace").split("\0")
            if "hls" not in args or WORK not in " ".join(args) + os.readlink("/proc/%s/cwd" % name):
                continue
            with open("/proc/%s/stat" % name) as f:
                stat = f.read().rsplit(")", 1)[1].split()
        except OSError:
            continue
        if not os.path.basename(args[0]).startswith("ffmpeg"):
            continue
        size = args[args.index("-s") + 1] if "-s" in args else ("sound" if "libx264" not in args else "1920x1080")
        out[int(name)] = (size, (int(stat[11]) + int(stat[12])) / HZ)
    return out


def packets(url, kind):
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", kind + ":0", "-show_entries", "packet=pts,flags", "-of", "csv=p=0", url],
                       capture_output=True, text=True, timeout=30)
    return [(int(p.split(",")[0]), p.split(",")[1]) for p in r.stdout.split()]


env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
os.makedirs(WORK + "/home", 0o700)
os.mkdir(WORK + "/out")
subprocess.run([DAEMON, "serve", WORK + "/s.freemix", "--port", str(free_port()), "--once"], env=env, check=True,
               stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
path = WORK + "/s.freemix/project.json"
with open(path) as f:
    doc = json.load(f)
project = doc["project"]
for row in project["inputs"]:
    if "Simulated" in row["kind"]:
        row["kind"]["Simulated"]["audio"] = {"Sine": {"frequency_hz": 997}}
# Program shows a hard picture: every pixel moves and carries noise. It arrives over SRT.
busy = "srt://127.0.0.1:%d" % free_port()
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=1920x1080:r=30:d=12,noise=alls=12:allf=t", "-f", "lavfi", "-i", "sine=997:r=48000:d=12",
                "-c:v", "libx264", "-preset", "veryfast", "-b:v", "16M", "-maxrate", "16M", "-bufsize", "8M", "-g", "30", "-pix_fmt", "yuv420p", "-c:a", "aac", WORK + "/busy.ts"], check=True)
heard = subprocess.run(["ffprobe", "-v", "error", "-probesize", "2000000", "-show_entries", "stream=channels", "-of", "csv=p=0", WORK + "/busy.ts"], capture_output=True, text=True)
if "1" not in heard.stdout.split() and "2" not in heard.stdout.split():
    sys.exit("FAILED: the test picture's file has no sound near its start: %s %s" % (heard.stdout, heard.stderr[:300]))
first = project["inputs"][0]
first["kind"] = {"NetworkStream": {"config": {"url": busy, "mode": "Listener", "reconnect_attempts": 200, "jitter_ms": 200}}}
number = first["id"]["value"] if isinstance(first["id"], dict) else first["id"]
target = {"id": 5, "name": "Web", "protocol": "Hls", "endpoint": "hls://%s/out/web" % WORK, "backup_endpoint": None, "key": None,
          "output": project["outputs"][0]["id"], "startup": "Stopped", "running": False, "video_bitrate_kbps": 4500,
          "reconnect_delay_ms": 200, "reconnect_attempts": 10, "srt_latency_ms": None, "srt_passphrase": None}
project["stream_targets"] = [target]
with open(path, "w") as f:
    json.dump(doc, f)

port = free_port()
log = open(WORK + "/log", "w")
daemon = subprocess.Popen([DAEMON, "serve", WORK + "/s.freemix", "--port", str(port), "--native-media", "--record-program", WORK + "/rec.mp4",
                           "--record-on-start", "--srt-input", "%d=listener:%s" % (number, busy[6:]), "--renditions", "%d=%s" % (target["id"], ",".join(RUNGS))], env=env, stdout=log, stderr=log)


class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *_):
        pass


web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Quiet, directory=WORK + "/out"))
threading.Thread(target=web.serve_forever, daemon=True).start()
base = "http://127.0.0.1:%d/web/" % web.server_port


def ladder():
    return media(port)["renditions"][0]


def wait(what, seconds, ready):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if ready():
                return time.time()
        except OSError:
            if daemon.poll() is not None:
                break
        time.sleep(0.1)
    print(open(WORK + "/log").read()[-1500:])
    sys.exit("FAILED: no %s in %d s" % (what, seconds))


source = None
try:
    wait("status", 30, lambda: media(port)["renditions"])
    q = urllib.request.Request("http://127.0.0.1:%d/api/stream/start" % port, method="POST", data=json.dumps({"target": target["id"]}).encode(),
                               headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})
    try:
        urllib.request.urlopen(q, timeout=5).read()
    except urllib.error.HTTPError as e:
        sys.exit("FAILED: start: %d %s" % (e.code, e.read()[:300]))
    # It calls again until it is let in, as an encoder in the field does.
    source = subprocess.Popen(["sh", "-c", "trap 'kill $p; exit' TERM; while :; do ffmpeg -nostdin -v error -re -stream_loop -1 -i \"$1\" -c copy -f mpegts \"$2\" & p=$!; wait $p; sleep 0.3; done",
                               "sender", WORK + "/busy.ts", busy + "?mode=caller&transtype=live"], stderr=subprocess.DEVNULL)
    for _ in range(100):
        if media(port)["srt"]["inputs"][0]["state"] == "connected":
            break
        time.sleep(0.2)
    else:
        sys.exit("FAILED: no picture: %s" % media(port)["srt"]["inputs"][0])
    wait("ladder on air", 30, lambda: ladder()["state"] == "live")

    before, began = encoders(), time.time()
    check(len(before) == len(RUNGS), "%d encoders: %s" % (len(before), before))
    time.sleep(SECONDS)
    after, took = encoders(), time.time() - began
    cost = {size: (cpu - before[pid][1]) / took for pid, (size, cpu) in after.items() if pid in before}
    for size, cores in sorted(cost.items(), key=lambda x: x[1]):
        print("  %-10s %.2f cores" % (size, cores))
    print("  together   %.2f cores for %d renditions" % (sum(cost.values()), len(cost)))

    # The master, over HTTP, and what each variant promises.
    master = urllib.request.urlopen(base + "index.m3u8", timeout=5).read().decode()
    check("TYPE=AUDIO" in master, "no audio group")
    lines = master.splitlines()
    variants = [(dict(re.findall(r'([A-Z-]+)=("[^"]*"|[^,]*)', lines[i].split(":", 1)[1])), lines[i + 1])
                for i in range(len(lines)) if lines[i].startswith("#EXT-X-STREAM-INF:")]
    check(len(variants) == len(RUNGS), "%d variants" % len(variants))
    sound = next(u for a, u in variants if "RESOLUTION" not in a)

    def segments(uri):
        text = urllib.request.urlopen(base + uri, timeout=5).read().decode().splitlines()
        return {text[i + 1]: float(l[8:].split(",")[0]) for i, l in enumerate(text) if l.startswith("#EXTINF:")}

    def rates(uri):
        """Peak and average over the listed segments, read as a viewer does."""
        peak = size = total = 0
        for name, length in segments(uri).items():
            n = len(urllib.request.urlopen(urljoin(base + uri, name), timeout=5).read())
            peak, size, total = max(peak, n * 8 / length), size + n * 8, total + length
        return peak, size / total

    own = {}
    for attrs, uri in variants:
        try:
            own[uri] = rates(uri)
        except urllib.error.HTTPError:
            own[uri] = rates(uri)  # The oldest segment left the list while we read.
    for attrs, uri in variants:
        extra = (0, 0) if uri == sound else own[sound]
        peak, average = own[uri][0] + extra[0], own[uri][1] + extra[1]
        said, usual = int(attrs["BANDWIDTH"]), int(attrs["AVERAGE-BANDWIDTH"])
        print("  %-10s declared %d peak, %d average; measured %d, %d; %s" % (attrs.get("RESOLUTION", "sound"), said, usual, peak, average, attrs["CODECS"]))
        check(peak <= said, "%s needs %d, declared %d" % (uri, peak, said))
        check(abs(usual - average) <= 0.35 * average, "%s averages %d, declared %d" % (uri, average, usual))
        shown = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,width,height,r_frame_rate,profile,level", "-of", "json",
                                base + uri], capture_output=True, text=True, timeout=30)
        for s in json.loads(shown.stdout)["streams"]:
            if s["codec_type"] == "video":
                check(attrs["RESOLUTION"] == "%dx%d" % (s["width"], s["height"]), "%s is %dx%d" % (uri, s["width"], s["height"]))
                num, den = map(int, s["r_frame_rate"].split("/"))
                check(abs(float(attrs["FRAME-RATE"]) - num / den) < 0.01, "%s runs at %s" % (uri, s["r_frame_rate"]))
                check('avc1.' in attrs["CODECS"] and attrs["CODECS"].split("avc1.")[1][4:6] == "%02x" % s["level"], "%s has level %d" % (uri, s["level"]))

    for (attrs, uri), text in zip(variants[:-1], RUNGS[1:]):
        wanted = int(text.split(":")[1]) * 1000
        check(own[uri][1] > wanted * 0.6, "%s is too easy a picture for a fair measure: %d of %d" % (uri, own[uri][1], wanted))

    def aligned(when):
        """The same segment starts at the same instant everywhere, with a keyframe."""
        lists = {uri: segments(uri) for _, uri in variants}
        names = sorted(set.intersection(*(set(x) for x in lists.values())))[1:]
        most = 0
        for name in names:
            first = {uri: packets(urljoin(base + uri, name), "v")[0] for _, uri in variants if uri != sound}
            check(len(set(first.values())) == 1 and all("K" in f for _, f in first.values()), "%s, %s: starts %s" % (when, name, first))
            heard = packets(urljoin(base + sound, name), "a")[0][0]
            most = max(most, abs(heard - next(iter(first.values()))[0]) / 90)
        check(len(names) >= 3, "%s: only %d shared segments" % (when, len(names)))
        check(most <= 45, "%s: sound starts %.1f ms off" % (when, most))
        print("  %s: %d shared segments start alike in every picture; sound within %.1f ms" % (when, len(names), most))

    def play(when):
        """Every variant as a player takes it: its picture with the sound group."""
        for n in range(len(variants) - 1):
            r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", base + "index.m3u8", "-map", "0:v:%d" % n, "-map", "0:a:0", "-t", "6",
                                "-f", "null", "-"], capture_output=True, text=True, timeout=60)
            check(r.returncode == 0 and not r.stderr.strip(), "%s: variant %d plays with %s" % (when, n, r.stderr.strip()[:200]))

    aligned("before the loss")
    play("before the loss")

    # One encoder dies. Only its own numbers may show it.
    start = ladder()
    victim = next(pid for pid, (size, _) in encoders().items() if size == "1280x720")
    others = {pid for pid in encoders() if pid != victim}
    os.kill(victim, signal.SIGKILL)
    killed = time.time()
    lost = wait("loss", 10, lambda: ladder()["state"] == "degraded")
    gone = wait("master without it", 10, lambda: "1280x720" not in urllib.request.urlopen(base + "index.m3u8", timeout=5).read().decode())
    back = wait("return", 60, lambda: ladder()["state"] == "live" and all(r["published"] for r in ladder()["rungs"]))
    now = ladder()
    print("  720p killed: seen after %.1f s, off the master after %.1f s, back on it after %.1f s" % (lost - killed, gone - killed, back - killed))
    check(others <= set(encoders()), "another encoder was replaced")
    check([r["restarts"] for r in now["rungs"]] == [0, 0, 1, 0], "restarts %s" % [r["restarts"] for r in now["rungs"]])
    check(now["dropped"] == start["dropped"], "the ladder dropped %d ticks" % (now["dropped"] - start["dropped"]))
    time.sleep(9)
    aligned("after its return")
    play("after its return")
    held = sorted("%s: %s" % (os.path.basename(d), " ".join(sorted(f))) for d, _, f in os.walk(WORK + "/out/web"))
    files = sum(len(f) for _, _, f in os.walk(WORK + "/out/web"))
    # Each rendition: the 6 segments in its list, 6 more that a late viewer may still ask for, up to 2 that
    # are new or being written, and 2 lists. Besides these the master playlist.
    check(files <= 4 * (6 + 6 + 2 + 2) + 1, "%d files on disk: %s" % (files, held))
    rec = next(d for d in media(port)["destinations"] if d["kind"] == "recorder" and d["desired"])
    feed = media(port)["srt"]["inputs"][0]
    print("  the SRT source: %d pictures, %d connections, %d ticks dropped, %d late" % (feed["pictures"], feed["generation"], feed["dropped"], feed["underruns"]))
    check(feed["generation"] == 1, "the SRT source had to connect %d times" % feed["generation"])
    print("  %d files on disk; recorder took %d frames, dropped %d, repeated %d" % (files, rec["accepted"], rec["dropped"], rec.get("repeated", 0)))
    check(rec["dropped"] == 0 and rec["state"] == "recording", "the recording: %s" % rec["state"])
finally:
    if source:
        source.terminate()
        source.wait()
    daemon.send_signal(signal.SIGTERM)
    try:
        code = daemon.wait(60)
    except subprocess.TimeoutExpired:
        daemon.kill()
        code = "hung"
check(code == 0, "the daemon ended with %s" % code)
r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v:0", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0",
                    whole_film(WORK + "/rec.mp4")], capture_output=True, text=True)
check(r.returncode == 0 and not r.stderr.strip() and int(r.stdout.strip(", \n") or 0) >= rec["accepted"], "the recording is not whole: %s %s" % (r.stdout, r.stderr[:200]))
if bad:
    print("FAILED: " + "; ".join(bad)[:1500])
sys.exit(1 if bad else 0)
