"""The cases of replay_export.sh. The judge knows the wall-clock frame numbers in the pictures, the cameras' tones and
the music's tone, and nothing of what the daemon thinks except where it compares."""
import bisect, datetime, glob, json, math, os, re, secrets, signal, socket, statistics, struct, subprocess, sys, threading, time, urllib.error, urllib.request

sys.path.insert(0, "tools/e2e")
from url_lib import server

# slow_disk.c knows a file by its real path, so a link in FM_WORK would let every call pass as if it were not ours.
BIN, WORK = os.environ["FM_BIN"], os.path.realpath(os.environ["FM_WORK"])
W, H, FPS, CELLS, CELL = 320, 180, 30, 20, 16
RATE = (30, 1)
CAMS = {101: 440, 102: 660, 103: 880}  # input: tone in Hz
MUSIC, MUSIC_PEAK, TONE_PEAK = 2500, 0.5, 0.2
TOKEN, OPERATOR = secrets.token_hex(32), secrets.token_hex(32)
# One fragment of a second, the input's own delay, and the manifest that says it is there.
REPLAY_WAIT = 2.5
FAILED = []
START = time.time()


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail) if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


# Scripts of others may run on this machine with a media server of their own.
RTSP_PORT, RTMP_PORT = ports(2)


# ------------------------------------------------------------------ the cameras

def picture(cam, n):
    """20 bits of the frame number, 4 bits of check, and the camera as the height of a white band."""
    bits = [(n >> (CELLS - 1 - i)) & 1 for i in range(CELLS)]
    row = b"".join(bytes([235 if b else 16]) * CELL for b in bits)
    check4 = (n ^ n >> 4 ^ n >> 8 ^ n >> 12 ^ n >> 16) & 15
    marks = [(check4 >> (3 - i)) & 1 for i in range(4)] + [1 if cam == c else 0 for c in CAMS] + [0] * (CELLS - 4 - len(CAMS))
    low = b"".join(bytes([235 if b else 16]) * CELL for b in marks)
    return row * 90 + low * 90


def read_picture(raw):
    def cells(y):
        r = raw[y * W:(y + 1) * W]
        return [sum(r[i * CELL + 5:i * CELL + 11]) / 6 for i in range(CELLS)]
    a, b = cells(45), cells(135)
    if any(70 < v < 185 for v in a + b[:4 + len(CAMS)]):
        return None
    n = int("".join("1" if v > 128 else "0" for v in a), 2)
    c = int("".join("1" if v > 128 else "0" for v in b[:4]), 2)
    cam = [k for k, v in zip(CAMS, b[4:4 + len(CAMS)]) if v > 128]
    return (cam[0], n) if len(cam) == 1 and c == (n ^ n >> 4 ^ n >> 8 ^ n >> 12 ^ n >> 16) & 15 else None


def pictures(path, *before):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", *before, "-i", path, "-map", "0:v:0", "-vf", f"scale={W}:{H}:out_range=tv", "-pix_fmt", "gray",
                          "-fps_mode", "passthrough", "-f", "rawvideo", "-"], capture_output=True).stdout
    return [read_picture(raw[i:i + W * H]) for i in range(0, len(raw) - W * H + 1, W * H)]


SENT = []  # What FFmpeg does with the pictures before it sends them.
EXTRA = ""  # What a camera's sound has besides its tone, as FFmpeg writes it.


class Camera(threading.Thread):
    """The number in a picture is the wall clock's frame at which it was made, so cameras agree by construction."""

    def __init__(self, cam):
        super().__init__(daemon=True)
        self.cam, self.off = cam, False
        self.p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{W}x{H}", "-r", "%d/%d" % RATE, "-i", "pipe:0",
                                   "-re", "-f", "lavfi", "-i", f"aevalsrc={TONE_PEAK}*sin(2*PI*{CAMS[cam]}*t){EXTRA}|{TONE_PEAK}*sin(2*PI*{CAMS[cam]}*t){EXTRA}:s=48000",
                                   *SENT, "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-crf", "16", "-g", "15", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k",
                                   "-f", "flv", f"rtmp://127.0.0.1:{RTMP_PORT}/cam{cam}"], stdin=subprocess.PIPE, stderr=open(f"{WORK}/cam{cam}.log", "w"))
        self.start()

    def run(self):
        n = int((time.time() - START) * FPS) + 1
        try:
            while not self.off:
                time.sleep(max(0, START + n / FPS - time.time()))
                self.p.stdin.write(picture(self.cam, n))
                n += 1
        except (BrokenPipeError, ValueError):
            pass

    def stop(self):
        self.off = True
        self.p.kill()
        self.p.wait()


# ------------------------------------------------------------------ the daemon

CONFIG = f"""
logLevel: warn
rtspAddress: 127.0.0.1:{RTSP_PORT}
rtspTransports: [tcp]
rtmpAddress: 127.0.0.1:{RTMP_PORT}
hls: no
srt: no
webrtc: no
moq: no
paths:
  all_others:
"""


def build_show(bundle):
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(bundle + "/project.json"))
    p = whole["project"]
    rate = {"num": RATE[0], "den": RATE[1]}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row0 = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    row0["kind"] = "Color"
    strip0 = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for cam in CAMS:
        row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
        row.update(id={"value": cam}, name=f"Cam {cam}", kind={"NetworkStream": {"config": {
            "url": f"rtsp://127.0.0.1:{RTSP_PORT}/cam{cam}", "transport": "RtspTcp", "reconnect_attempts": 3}}})
        strip["input"] = {"value": cam}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    json.dump(whole, open(bundle + "/project.json", "w"))


class Daemon:
    def __init__(self, name):
        self.name, self.dir = name, f"{WORK}/{name}"
        for d in ("rec", "out", "home"):
            os.makedirs(f"{self.dir}/{d}")
        self.http, self.control = ports(2)
        self.bundle = f"{WORK}/{name}.freemix"
        build_show(self.bundle)
        args = [BIN + "/freemixd", "serve", self.bundle, "--native-media", "--port", str(self.http), "--control-listen", f"127.0.0.1:{self.control}",
                "--allow-replay", "101", "--replay-dir", f"{self.dir}/store", "--replay-export-dir", f"{self.dir}/out", "--replay-music-dir", f"{WORK}/music",
                "--replay-audio", "mute", "--record-direct", f"103={self.dir}/rec/cam103.mp4"]
        for cam in CAMS:
            args += ["--allow-network-input", str(cam)]
        for cam in (101, 102):
            args += ["--record-iso", f"{cam}={self.dir}/rec/cam{cam}.mp4"]
        self.args, self.log = args, f"{self.dir}/daemon.log"
        self.launch()

    def launch(self):
        env = dict(os.environ, HOME=f"{self.dir}/home", FREEMIX_ADMIN_TOKEN=TOKEN, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=secrets.token_hex(32))
        self.p = subprocess.Popen(self.args, stdin=subprocess.DEVNULL, stdout=open(self.log, "a"), stderr=subprocess.STDOUT, env=env)
        end = time.time() + 60
        while self.cli("replay", "status").returncode != 0:
            if self.p.poll() is not None or time.time() > end:
                print(open(self.log).read()[-2500:], self.last.stderr[-500:])
                raise SystemExit("the daemon did not start")
            time.sleep(0.1)

    def cli(self, *words):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN)
        self.last = subprocess.run([BIN + "/freemix-cli", "remote", f"127.0.0.1:{self.control}", *map(str, words)], capture_output=True, text=True, env=env, timeout=90)
        return self.last

    def do(self, *words):
        r = self.cli(*words)
        if r.returncode != 0:
            print("  " + " ".join(map(str, words)) + " -> " + (r.stderr + r.stdout)[-400:])
        return r

    def status(self, what="replay"):
        return json.loads(self.do(what, "status", "--json").stdout)

    def session(self):
        end = time.time() + 30
        while time.time() < end:
            for path in glob.glob(f"{self.dir}/rec/freemix-session-*.json"):
                m = json.load(open(path))
                if len([f for f in m["files"] if f["start"] is not None]) >= 2:
                    return m
            time.sleep(0.2)
        raise SystemExit("no session manifest came")

    def direct(self):
        """What the daemon says of its direct recordings, and the files there are."""
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/media/status", headers={"Authorization": f"Bearer {OPERATOR}"})
        try:
            text = urllib.request.urlopen(ask, timeout=10).read().decode()
        except urllib.error.HTTPError as e:
            text = f"status {e.code} {e.read()[:200]}"
        at = text.find('"direct')
        return text[max(0, at):][:500], sorted(os.listdir(f"{self.dir}/rec"))

    def agent(self, method, args):
        """One call as an agent makes it: exit code, answer."""
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN)
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, "-", "--control", f"127.0.0.1:{self.control}", "--project", str(args.get("project", 1)), "--grant", "replay"],
                           input=json.dumps(args), capture_output=True, text=True, env=env, timeout=30)
        text = r.stdout or r.stderr
        try:
            return r.returncode, json.loads(text)
        except ValueError:
            return r.returncode, {"text": text}

    def stop(self):
        self.p.send_signal(signal.SIGTERM)
        try:
            return self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            return "killed"


def number(tc):
    h, m, s, f = map(int, re.split("[:;]", tc))
    return ((h * 60 + m) * 60 + s) * FPS + f


def label(n):
    n %= 24 * 3600 * FPS
    return "%02d:%02d:%02d:%02d" % (n // FPS // 3600, n // FPS // 60 % 60, n // FPS % 60, n % FPS)


def file_numbers(path):
    """Frame number in every picture of a finished camera file."""
    return pictures(path)


# ------------------------------------------------------------------ the sound

def sound(path):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-af", "pan=mono|c0=c0", "-ar", "48000", "-f", "f32le", "-"], capture_output=True).stdout
    return struct.unpack(f"<{len(raw) // 4}f", raw)


def wave(x, hz):
    """One tone in a stretch of sound: peak and phase as a complex number."""
    k = 2 * math.pi * hz / 48000
    return complex(sum(v * math.cos(k * i) for i, v in enumerate(x)), sum(v * math.sin(k * i) for i, v in enumerate(x))) * 2 / max(1, len(x))


def tone(x, hz):
    return abs(wave(x, hz))


def apart(x, y, hz):
    """The most by which two sounds differ in a tone, in any 20 ms. One sample of shift is 0.012 at 440 Hz."""
    n = min(len(x), len(y))
    return max(abs(wave(x[i:i + 960], hz) - wave(y[i:i + 960], hz)) for i in range(0, n - 960, 960))


def quietest(x, hz):
    return min(tone(x[i:i + 960], hz) for i in range(0, len(x) - 960, 960))


# ------------------------------------------------------------------ the cases

def offsets(d, m, first, count):
    """The numbers that each recorded file shows at session frames, by its own place in the session."""
    zero = number(m["start_timecode"])
    out = {}
    for f in m["files"]:
        cam = f["role"]["Iso"]["input"]
        nums = file_numbers(f"{d.dir}/rec/{f['file']}")
        # The file lacks the frames that the show skipped, so what follows them lies earlier in it.
        at, places = f["start"], []
        gaps = sorted((g["start"], g["end"]) for g in f["gaps"] if g["kind"] == "FramesMissing")
        while len(places) < len(nums):
            while gaps and gaps[0][0] <= at:
                at = max(at, gaps.pop(0)[1])
            places.append(at)
            at += 1
        out[cam] = {at: n[1] for at, n in zip(places, nums) if n}
    return zero, out


def camera_files(d):
    """How even the daemon's own camera files are: what replay had to work with."""
    for path in sorted(glob.glob(f"{d.dir}/rec/cam10?.mp4")):
        cam = int(path[-7:-4])
        n = [x[1] if x else -1 for x in file_numbers(path)]
        steps = [b - a for a, b in zip(n, n[1:])]
        x = sound(path)
        tones = " ".join("%.2f" % quietest(x[i:i + 48000], CAMS[cam]) for i in range(0, len(x) - 47999, 48000))
        print(f"  file {cam}: {len(n)} pictures, uneven {[(i, s) for i, s in enumerate(steps) if s != 1 and i > 60][:24]}; {len(x)} samples, least tone each second {tones}")
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a:0", "-show_entries", "packet=pts,duration,pos", "-of", "csv=p=0", f"{d.dir}/rec/cam103.mp4"], capture_output=True, text=True).stdout.split()
    rows = [list(map(int, x.strip(",").split(",")[:3])) for x in r]
    print("  sound packets of 103 that do not follow the one before:", [(i, b[0] / 48000, b[0] - a[0] - a[1]) for i, (a, b) in enumerate(zip(rows, rows[1:])) if b[0] != a[0] + a[1]][:20], "of", len(rows), rows[:3])
    print("  cores", os.cpu_count(), "load", os.getloadavg())


def from_file(d, m, cam, at, frames):
    """What a camera's own file has at session frames: numbers in the pictures, and sound. Holes of the live input are in it."""
    row = next(f for f in m["files"] if f["role"]["Iso"]["input"] == cam)
    first, path = at - row["start"], f"{d.dir}/rec/{row['file']}"
    shown = [p[1] if p else None for p in file_numbers(path)[first:first + frames]]
    heard = sound(path)[first * 1600:(first + frames) * 1600]
    steps = sum(b - a != 1 for a, b in zip(shown, shown[1:]))
    least = quietest(heard, CAMS[cam])
    if steps or least < TONE_PEAK * 0.8:
        print(f"  the live input of camera {cam} was not whole at {at}: {steps} uneven steps, least tone {least:.3f}")
    return shown, heard


def capture(d, m, at, frames, inputs=None, name=None, delay=None):
    zero = number(m["start_timecode"])
    words = ["replay", "capture-recorded", m["session"], label(zero + at), label(zero + at + frames)]
    if inputs:
        words += ["--inputs", ",".join(map(str, inputs))]
    if name:
        words += ["--name", name]
    if delay is not None:
        words += ["--direct-delay", f"103={delay}"]
    return d.do(*words)


REEL_AT = 91  # session frame of the first event, no whole number of nanoseconds; the others follow 75 frames apart


def reel_case(d, m):
    at = REEL_AT
    for i, name in enumerate(["Goal", "Save", "Slow"]):
        r = capture(d, m, at + 75 * i, 60, [101, 102], name)
        check(f"event {name} is made of the files while they grow", r.returncode == 0)
    events = {e["name"]: e for e in d.status()["events"]}
    ids = [events[n]["id"] for n in ("Goal", "Save", "Slow")]
    d.do("replay", "main-angle", ids[1], 102)
    d.do("replay", "tag", ",".join(map(str, ids)), "+best")
    d.do("replay", "tag", ids[0], "+goal", "+home, team")
    d.do("replay", "mark", ids[0], "rating=5", "colour=green", "keeper=on")
    d.do("replay", "bin", "add", "First half")
    place = d.status()["bins"][0]["id"]
    d.do("replay", "bin", "place", place, "events=%d,%d" % (ids[0], ids[1]))
    d.do("replay", "delete", ids[0])
    gone = len(d.status()["events"]) == 2
    d.do("reel", "undo")
    now = {e["name"]: e for e in d.status()["events"]}
    check("a deleted event comes back with its ID, tags and bin", gone and now["Goal"]["id"] == ids[0] and set(now["Goal"]["tags"]) == {"best", "goal", "home, team"} and now["Goal"]["bins"] == [place] and now["Goal"]["rating"] == 5, now["Goal"])
    found = json.loads(d.do("replay", "find", "tag=best", "bin=%d" % place, "--json").stdout)
    check("a filter finds what is tagged and in the bin", [e["id"] for e in found] == ids[:2], [e["id"] for e in found])
    built = d.do("reel", "build", "Best", "tag=best")
    reel = d.status("reel")["reels"][0]
    check("a filter becomes a reel in the order of time", built.returncode == 0 and [(c["event"], c["angle"]) for c in reel["clips"]] == list(zip(ids, (101, 102, 101))), reel["clips"])
    d.do("reel", "clip", reel["reel"], "at:2", "set", "%d:101,speed=50" % ids[2])
    r = d.do("reel", "music", reel["reel"], "/music/bed.wav", "level=60", "duck=25", "in-ms=500", "fade-out-ms=0")
    check("music is put under the reel", r.returncode == 0)
    before = d.status("reel")["reels"][0]
    r = d.do("reel", "export", reel["reel"], "/exports/best.mp4", "--wait", "--seconds", "120")
    check("the reel is exported while the cameras still record", r.returncode == 0)
    return ids, place, before


def judge_export(d, m, reel):
    path = f"{d.dir}/out/best.mp4"
    shown = pictures(path)
    want = [60, 60, 120]
    check("the movie has exactly its frames", len(shown) == sum(want), f"{len(shown)} of {sum(want)}")
    check("every picture is whole", None not in shown, sum(p is None for p in shown))
    parts, files, at = [], [], 0
    for n, cam, slow in zip(want, (101, 102, 101), (1, 1, 2)):
        part = [p for p in shown[at:at + n] if p]
        k = len(parts)
        files.append(from_file(d, m, cam, REEL_AT + 75 * k, 60))
        numbers = [files[k][0][i // slow] for i in range(n)]
        same = sum(p[1] == q for p, q in zip(part, numbers))
        check(f"clip {k + 1} is camera {cam}, frame for frame as in its file", {p[0] for p in part} == {cam} and same == n, f"numbers {part[0][1]}..{part[-1][1]}, {same} of {n} the same")
        parts.append((at, n))
        at += n
    x = sound(path)
    check("the sound is as long as the picture", abs(len(x) - len(shown) * 1600) <= 1600, f"{len(x)} samples for {len(shown) * 1600}")
    inner = lambda i: x[(parts[i][0] + 12) * 1600:(parts[i][0] + parts[i][1] - 12) * 1600]
    for i, hz in enumerate((440, 660)):
        begin, end = parts[i][0] + 1, parts[i][0] + parts[i][1] - 1
        off, other = apart(x[begin * 1600:end * 1600], files[i][1][1600:-1600], hz), tone(inner(i), 1100 - hz)
        check(f"clip {i + 1} has the sound of its file on the same samples", off < 0.02 and other < 0.01, "differs by %.4f, other camera %.4f" % (off, other))
    levels = [tone(inner(i), MUSIC) for i in range(3)]
    duck, full = MUSIC_PEAK * 0.6 * 0.25, MUSIC_PEAK * 0.6
    check("the music is ducked under clip sound and full under a muted clip", all(abs(v - w) < w * 0.06 for v, w in zip(levels, (duck, duck, full))),
          "peaks %s, wanted %.3f %.3f %.3f" % (" ".join("%.3f" % v for v in levels), duck, duck, full))
    check("the slow clip is silent but for the music", tone(inner(2), 440) < 0.005 and quietest(inner(2), MUSIC) > full * 0.9)
    stats = subprocess.run(["ffmpeg", "-nostdin", "-i", path, "-af", "astats=metadata=0:measure_perchannel=none", "-f", "null", "-"], capture_output=True, text=True).stderr
    peak = float(re.search(r"Peak level dB: (-?[\d.]+)", stats).group(1))
    check("astats sees no clipping", -14 < peak < -6, f"peak {peak} dB")
    return shown


def judge_records(d, m, ids, place, shown):
    path = f"{d.dir}/out/best.mp4"
    rec = json.load(open(path + ".clips.json"))
    text = json.dumps(rec)
    clips = rec["clips"]
    check(".clips.json has clips, events, tags, bins and files", [c["event"] for c in clips] == ids and set(clips[0]["tags"]) == {"best", "goal", "home, team"} and clips[0]["rating"] == 5
          and clips[0]["keeper"] and clips[0]["bins"] == ["First half"] and clips[2]["bins"] == [] and len({c["clip"] for c in clips}) == 3
          and all(c["sources"][0]["session"] == m["session"] for c in clips))
    check(".clips.json has the music cue", "bed.wav" in text and rec.get("music") and rec["music"]["cue"] >= 1, rec.get("music"))
    sheet = json.load(open(f"{d.dir}/rec/freemix-replay-{m['session']}.json"))
    check("the session's sheet has the events and the reel", [e["event"] for e in sheet["events"]][:3] == ids and [c["event"] for c in sheet["reels"][0]["clips"]] == ids
          and sheet["events"][0]["bins"] == ["First half"])
    # Built again from the cut list and the camera files alone, by a reader that knows CMX3600 and nothing of FreeMix.
    rows = read_edl(open(path + ".edl").read())
    check("the cut list has three rows with IDs and tags", [r["event"] for r in rows] == ids and "FREEMIX TAG: home, team" in rows[0]["notes"], [(r["reel"], r["speed"]) for r in rows])
    files, again = {}, []
    for r in rows:
        f = next(x for x in m["files"] if os.path.basename(x["file"]) == r["file"])
        if f["file"] not in files:
            name = f"{d.dir}/rec/{f['file']}"
            tc = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream_tags=timecode:format_tags=timecode", "-of", "csv=p=0", name], capture_output=True, text=True).stdout.split()
            files[f["file"]] = (number(tc[0].strip(",")), file_numbers(name))
        zero, nums = files[f["file"]]
        for k in range(r["record"][1] - r["record"][0]):
            again.append(nums[r["source"][0] - zero + int(k * r["speed"] / 100)])
    same = sum(a == b for a, b in zip(again, shown))
    check("the list and the files alone give the same reel, picture for picture", len(again) == len(shown) and same == len(shown), f"{same} of {len(shown)}")
    import opentimelineio as otio
    timeline = otio.adapters.read_from_file(path + ".edl", "cmx_3600", rate=FPS)
    cut = list(timeline.find_clips())
    check("OpenTimelineIO reads the list", [int(c.range_in_parent().start_time.value) for c in cut] == [0, 60, 120] and [len(c.markers) for c in cut] == [1, 1, 1], [c.name for c in cut])


def read_edl(text):
    rows = []
    for line in text.splitlines():
        cut = re.fullmatch(r"(\d{3})  (\S{1,8}) +V +C +(\S+) (\S+) (\S+) (\S+)", line)
        if cut:
            t = [number(x) for x in cut.groups()[2:]]
            assert t[1] > t[0] and t[3] > t[2] and int(cut[1]) == len(rows) + 1, line
            assert not rows or rows[-1]["record"][1] == t[2], line
            rows.append({"reel": cut[2], "source": t[:2], "record": t[2:], "speed": 100, "notes": [], "file": None, "event": None})
        elif line.startswith("M2"):
            rows[-1]["speed"] = round(float(line.split()[2]) / FPS * 100)
        elif line.startswith("* "):
            rows[-1]["notes"].append(line[2:])
            if line.startswith("* SOURCE FILE: "):
                rows[-1]["file"] = line[15:]
            if line.startswith("* FREEMIX EVENT ID: "):
                rows[-1]["event"] = int(line[20:])
        else:
            assert line == "" or line.startswith(("TITLE:", "FCM:")), line
    return rows


def sheet_of(d):
    p = f"{d.dir}/rec/cam103.mp4.sync.json"
    return json.load(open(p)) if os.path.exists(p) else None


def direct_error(d, m, first, count, delay=0):
    """Numbers of the direct file minus those of camera 101 at the same session frames, by the sheet alone."""
    s = sheet_of(d)
    _, shown = offsets(d, m, first, count)
    path = f"{d.dir}/rec/cam103.mp4"
    nums = file_numbers(path)
    # The sheet has the session time of the first picture. Sound may begin before it.
    probe = lambda *a: subprocess.run(["ffprobe", "-v", "error", *a, "-of", "csv=p=0", path], capture_output=True, text=True).stdout.split()
    times = sorted(float(x.strip(",")) for x in probe("-select_streams", "v:0", "-show_entries", "packet=pts_time") if x.strip(",") != "N/A")
    times = [t - times[0] for t in times]
    start = s["arrival_us"] / 1e6 * FPS - delay / 1000 * FPS
    out = []
    for at in range(first, first + count):
        i = bisect.bisect_right(times, (at - start) / FPS + 0.002) - 1
        if at in shown[101] and 0 <= i < len(nums) and nums[i]:
            out.append(nums[i][1] - shown[101][at])
    return s, out


def compare(d, m, at, delay, name):
    """Plays one moment from the direct camera and then from camera 101 through replay: frames by which the first is newer."""
    if capture(d, m, at, 60, None if delay else [101, 103], name, delay).returncode != 0:
        return []
    event = next(e for e in d.status()["events"] if e["name"] == name)["id"]
    d.do("reel", "create", name, "%d:103" % event, "%d:101" % event)
    r = d.do("reel", "export", max(x["reel"] for x in d.status("reel")["reels"]), f"/exports/{name}.mp4", "--wait", "--seconds", "120")
    if not check(f"a reel plays the direct camera ({name})", r.returncode == 0):
        for path in glob.glob(f"{d.dir}/store/**/*.json", recursive=True):
            for why in re.findall(r'"Failed".{0,300}', open(path).read()):
                print("  why:", why)
        return []
    got = pictures(f"{d.dir}/out/{name}.mp4")
    good = len(got) == 120 and None not in got and {p[0] for p in got[:60]} == {103} and {p[0] for p in got[60:]} == {101}
    x = sound(f"{d.dir}/out/{name}.mp4")
    direct = quietest(x[12 * 1600:48 * 1600], 880)
    shown, heard = from_file(d, m, 101, at, 60)
    off = apart(x[61 * 1600:119 * 1600], heard[1600:59 * 1600], 440)
    check(f"its pictures and sound are those of the files ({name})", good and [p[1] for p in got[60:]] == shown and direct > TONE_PEAK * 0.8 and off < 0.02,
          "%d pictures, camera 101 %s..%s as in the file %s..%s, least direct tone %.3f, sound differs by %.4f" % (len(got), got[60:61], got[-1:], shown[:1], shown[-1:], direct, off))
    if direct <= TONE_PEAK * 0.8:
        print("  direct tone each 20 ms:", " ".join("%.2f" % tone(x[i:i + 960], 880) for i in range(12 * 1600, 48 * 1600 - 960, 960)))
    for part in (got[:60], got[60:]):
        odd = [(i, b[1] - a[1]) for i, (a, b) in enumerate(zip(part, part[1:])) if a and b and b[1] - a[1] != 1]
        if odd:
            print("  uneven steps in the reel:", odd)
    return [a[1] - b[1] for a, b in zip(got[:60], got[60:])] if good else []


def waits(d, m):
    """Seconds from a moment, by the show's own timecode, until an event that ends there exists."""
    out = []
    for i in range(8):
        now = datetime.datetime.now(datetime.timezone.utc)
        at = int(((now.hour * 60 + now.minute) * 60 + now.second + now.microsecond / 1e6) * FPS) - number(m["start_timecode"])
        zero = time.time()
        if not check(f"an event that ends now is saved ({i + 1})", capture(d, m, at - 60, 60, [101, 102], f"now{i}").returncode == 0):
            return []
        out.append(time.time() - zero)
        time.sleep(0.37)
    return out


def agent_refusals(d):
    """An agent hears why the daemon refuses, also when it repeats the call."""
    _, show = d.agent("show.get", {})
    project = json.load(open(d.bundle + "/project.json"))["project"]["id"]["value"]
    guard = {"project": str(project), "log": show.get("log"), "revision": show.get("revision")}
    for method, more, reason in [("replay.captureMarks", {}, "no_replay_inputs"), ("reels.build", {"reel": "99", "name": "None", "tags": ["nobody"]}, "no_match")]:
        call = dict(guard, retryKey="why." + reason, **more)
        code, first = d.agent(method, call)
        _, again = d.agent(method, call)
        check(f"an agent hears why {method} is refused", code != 0 and first.get("code") == "conflict" and first.get("reason") == reason and first == again and "refused:" in first.get("message", ""), first)


def main():
    os.makedirs(f"{WORK}/music")
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"aevalsrc={MUSIC_PEAK}*sin(2*PI*{MUSIC}*t)|{MUSIC_PEAK}*sin(2*PI*{MUSIC}*t):s=48000:d=30", "-c:a", "pcm_s16le", f"{WORK}/music/bed.wav"], check=True)
    mtx = server(WORK, CONFIG)
    cams = [Camera(c) for c in CAMS]
    daemons = []
    try:
        time.sleep(3)
        b = Daemon("show")
        daemons.append(b)
        m = b.session()
        time.sleep(15)
        ids, place, reel = reel_case(b, m)
        # replay_direct.sh has the cases that stay refused.
        # No part of the file that another moment here plays too: the sound of a direct recording has the sender's whole
        # milliseconds, so where two decoders meet it may step by up to one.
        own = compare(b, m, 300, None, "own")
        loose = next(e for e in b.status()["events"] if e["name"] == "own").get("loose") or [{"frames": 0}]
        # Its place is where the show had camera 103, and the show may have two cameras some frames apart.
        # replay_direct.sh compares each input with itself, within the stated bound.
        most = loose[0]["frames"] + 3
        check("without a stated delay the daemon finds a direct recording's place by itself", own and loose[0]["frames"] and max(map(abs, own)) <= most, f"{min(own, default='-')}..{max(own, default='-')} frames from camera 101, at most {most}")
        agent_refusals(b)
        # What an operator does with a clap: show one moment from both cameras, and count the frames between them.
        late = waits(b, m)
        check("what just happened can be replayed soon", late and max(late) <= REPLAY_WAIT, "after %s s" % " ".join("%.2f" % x for x in late))
        first = compare(b, m, 200, 0, "clap")
        gap = statistics.mean(first)
        delay = round(-gap * 1000 / FPS)
        print(f"  clap: the direct pictures are {gap:+.2f} frames newer ({min(first)}..{max(first)}), so the delay is {delay} ms")
        time.sleep(6)
        now = max(f["gaps_known_to"] for f in m["files"]) + 330
        both = compare(b, m, now, delay, "both")
        row = next(e for e in b.status()["events"] if e["name"] == "both")
        loose = row.get("loose")
        check("the event has all three cameras, the direct one marked approximate", len(row["angles"]) == 3 and loose and loose[0]["angle"] == 103, loose)
        bound = loose[0]["frames"] if loose else 0
        check("replay shows both cameras at the same moment, within the stated bound", both and max(map(abs, both)) <= bound,
              f"error {min(both, default='-')}..{max(both, default='-')} frames, stated {bound}")
        print("  load while recording", os.getloadavg())
        check("the daemon stops cleanly", b.stop() == 0)
        camera_files(b)
        m = b.session()
        shown = judge_export(b, m, reel)
        judge_records(b, m, ids, place, shown)
        s, off = direct_error(b, m, 240, 300, delay)
        check("the direct recording lies within its stated bound of camera 101", off and max(abs(v) for v in off) <= bound,
              f"error {min(off)}..{max(off)} frames, mean {statistics.mean(off):+.2f}, stated {bound}; measured spread {s['spread_us'] / 1000:.1f} ms, drift {s['drift_us'] / 1000:.1f} ms, jumps {s['jumps']}")
    finally:
        for d in daemons:
            if d.p.poll() is None:
                d.p.kill()
        for c in cams:
            c.stop()
        mtx.kill()
    if FAILED:
        print(f"FAIL {len(FAILED)}: " + "; ".join(FAILED))
    sys.exit(1 if FAILED else 0)


if __name__ == "__main__":
    main()
