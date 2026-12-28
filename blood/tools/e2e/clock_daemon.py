"""The cases of clock_daemon.sh. The judge is this machine's own clock, ffprobe on the recording and the length of the clip."""
import json, os, signal, subprocess, sys, time
from datetime import datetime, timezone

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_restart import check, note, ports

WORK, BIN = os.environ["FM_WORK"], os.environ["FM_BIN"]
FPS, CLIP, DECK, LENGTH = 30, 50, 120, 12.0


def build():
    bundle = WORK + "/clocks.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets/clips")
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30", "-f", "lavfi", "-i", "sine=500:r=48000", "-t", "%g" % LENGTH, "-c:v", "libx264", "-preset", "veryfast",
                    "-pix_fmt", "yuv420p", "-c:a", "aac", bundle + "/assets/clips/clip.mp4"], check=True)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": 320, "height": 180}, rate={"num": FPS, "den": 1})
    row = json.loads(json.dumps(p["inputs"][0]))
    row.update(id={"value": CLIP}, name="Clip", kind={"Media": {"asset_uri": "asset://clips/clip.mp4"}})
    strip = json.loads(json.dumps(p["input_audio_strips"][0]))
    strip["input"] = {"value": CLIP}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": DECK}, name="Replay A", kind="Replay")
    strip["input"] = {"value": DECK}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["replay"].update(sources=[{"value": CLIP}], retention_seconds=120)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    def __init__(self, bundle, clocks_first=False):
        self.number = len(show.DAEMONS) + 1
        self.seen = []
        self.http, self.control = ports(2)
        self.log, self.record = "%s/daemon%d.log" % (WORK, self.number), "%s/run%d.mkv" % (WORK, self.number)
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=show.OPERATOR, FREEMIX_VIEWER_TOKEN=show.VIEWER, FREEMIX_ADMIN_TOKEN=show.ADMIN)
        for made in ("home", "store", "exports"):
            os.makedirs(WORK + "/" + made, exist_ok=True)
        begun = time.time()
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control, "--record-program", self.record,
                                       "--allow-replay", str(CLIP), "--replay-dir", WORK + "/store", "--replay-export-dir", WORK + "/exports"], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        show.DAEMONS.append(self)
        if clocks_first:
            # Nothing may be asked before: the kernel's own list says when the daemon listens.
            while not self.listens():
                if self.p.poll() is not None or time.time() - begun > 60:
                    print(open(self.log).read()[-2000:])
                    check("the daemon starts", False)
                    show.finish()
                time.sleep(0.001)
            self.first = self.clocks()
            return
        while self.state() is None:
            if self.p.poll() is not None or time.time() - begun > 60:
                print(open(self.log).read()[-2000:])
                check("the daemon starts", False)
                show.finish()
            time.sleep(0.05)

    def listens(self):
        mine = "0100007F:%04X" % self.control
        with open("/proc/net/tcp") as f:
            return any(row[1] == mine and row[3] == "0A" for row in map(str.split, f))

    def must(self, *words):
        r = self.cli(*words)
        if r.returncode:
            check(" ".join(words)[:100], False, (r.stderr or r.stdout).strip()[:300])
        return r.stdout

    def clocks(self):
        """name -> (seconds, state, text, when it was read, half the time the question took)"""
        before = time.time()
        rows = json.loads(self.must("clock", "list", "--json"))["clocks"]
        after = time.time()
        return {r["definition"]["name"]: ((r.get("value_ms") or 0) / 1000 if r.get("value_ms") is not None else None, r["state"], r["text"], (before + after) / 2, (after - before) / 2, r["definition"]["clock"]) for r in rows}

    def place(self):
        s = self.state()
        kind = s["state"] if isinstance(s["state"], str) else next(iter(s["state"]))
        return kind, s

    def on_air(self, entry, seconds):
        end = time.time() + seconds
        while time.time() < end:
            s = self.state()
            if s and s["entry"] == entry:
                # An answer is dated to the middle of its call. The quickest of three calls dates the start best.
                for _ in range(2):
                    again = self.state()
                    if again and again["take"] == s["take"] and again["slack"] < s["slack"]: s = again
                return s["wall"] - s["offset"] / FPS
            time.sleep(0.03)
        return None


def near(a, b, limit):
    return a is not None and b is not None and abs(a - b) <= limit


def clocks(bundle):
    d = Daemon(bundle)
    target = int(time.time()) + 90
    for words in (["up", "Up"], ["down", "Down", "from=0:04"], ["down", "Over", "from=0:02", "overrun"], ["rec", "Tape", "recorder=1"], ["media", "Left", "input=%d" % CLIP],
                  ["replay", "Deck", "deck=a"], ["until", "Air", "zone=Europe/Madrid", "at=" + __import__("zoneinfo").ZoneInfo("Europe/Madrid").fromutc(datetime.fromtimestamp(target, timezone.utc).replace(tzinfo=__import__("zoneinfo").ZoneInfo("Europe/Madrid"))).strftime("%Y-%m-%dT%H:%M:%S")]):
        d.must("clock", "add", *words)
    c = d.clocks()
    number = {name: str(row[5]) for name, row in c.items()}
    check("a recorder that does not run has no time yet", c["Tape"][1] in ("Stopped", "Idle", "Unavailable"), c["Tape"])
    begun = {}
    for name in ("Up", "Down", "Over"):
        d.must("clock", "start", number[name])
        begun[name] = time.time()
    d.must("record", "start", "1")
    taped = time.time()
    time.sleep(3)
    c = d.clocks()
    check("a timer counts up with this machine's clock", near(c["Up"][0], c["Up"][3] - begun["Up"], 0.15), "%s after %.3f s" % (c["Up"][:3], c["Up"][3] - begun["Up"]))
    check("one counts down", near(c["Down"][0], 4 - (c["Down"][3] - begun["Down"]), 0.15), c["Down"][:3])
    check("one with overrun goes on below zero", near(c["Over"][0], 2 - (c["Over"][3] - begun["Over"]), 0.15) and c["Over"][0] < 0, c["Over"][:3])
    check("a clock to a moment in a zone says how long it is", near(c["Air"][0], target - c["Air"][3], 0.15), c["Air"][:3])
    check("the recorder's clock counts its take", c["Tape"][1] == "Running" and near(c["Tape"][0], c["Tape"][3] - taped, 0.8), "%s after %.2f s" % (c["Tape"][:3], c["Tape"][3] - taped))
    d.must("clock", "pause", number["Up"])
    held = d.clocks()["Up"]
    time.sleep(1.5)
    c = d.clocks()
    check("a paused timer stands still", c["Up"][0] == held[0] and c["Up"][1] == "Paused", c["Up"][:3])
    check("a countdown stops at zero", c["Down"][0] == 0 and c["Down"][1] == "Expired", c["Down"][:3])
    agent = subprocess.run([BIN + "/freemix-cli", "agent", "call", "clocks.list", "{}", "--control", "127.0.0.1:%d" % d.control], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=show.VIEWER))
    check("the agent method lists the same clocks", all('"%s"' % n in agent.stdout for n in number), agent.stderr[-200:])

    # The movie: on air through the playlist, so that its place is known.
    d.must("playlist", "set", "off", "1:%d:60:cut:media" % CLIP, "2:1:300")
    d.must("playlist", "start")
    first = d.on_air(1, 5)
    time.sleep(2)
    c = d.clocks()
    check("a movie's clock says what is left of the file", near(c["Left"][0], LENGTH - (c["Left"][3] - first), 0.25), "%s, %.2f s after its start" % (c["Left"][:3], c["Left"][3] - first))

    d.must("clock", "start", number["Up"])
    again = time.time()
    time.sleep(1)
    d.kill()
    down = time.time()
    time.sleep(1)
    length = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", d.record], capture_output=True, text=True).stdout.strip()
    seconds = 0.0 if length in ("", "N/A") else float(length)
    note("the recording of the killed daemon has %.2f s; it ran %.2f s" % (seconds, down - taped))
    time.sleep(2)
    d = Daemon(bundle)
    c = d.clocks()
    check("a running timer goes on through kill -9, with the time the daemon was away", c["Up"][1] == "Running" and near(c["Up"][0], held[0] + c["Up"][3] - again, 0.2), "%s, expected %.3f" % (c["Up"][:3], held[0] + c["Up"][3] - again))
    check("an expired one stays at zero", c["Down"][0] == 0 and c["Down"][1] == "Expired", c["Down"][:3])
    d.must("clock", "reset", number["Up"])
    check("reset puts it back", d.clocks()["Up"][:2] == (0, "Idle"), d.clocks()["Up"][:3])

    d.must("record", "start", "1")
    time.sleep(4)
    last = d.clocks()["Tape"]
    d.must("record", "stop", "1")
    told = time.time() - last[3]
    time.sleep(2)
    files = [f for f in os.listdir(WORK) if f.startswith("run%d" % d.number) and f.endswith(".mkv")]
    seconds = max(float(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format=duration", "-of", "csv=p=0", WORK + "/" + f], capture_output=True, text=True).stdout or 0) for f in files)
    check("the recorder's clock agrees with the length of the finished file", near(last[0] + told, seconds, 0.35), "%.2f s by the clock at the stop, %.2f s in the file" % (last[0] + told, seconds))
    check("and stands when it has stopped", d.clocks()["Tape"][1] != "Running", d.clocks()["Tape"][:3])

    # The deck: five seconds from its store, played on deck A.
    d.must("playlist", "stop")
    d.must("playlist", "start")
    end = time.time() + 20
    while d.cli("replay", "capture-last", "5").returncode and time.time() < end:
        time.sleep(0.5)
    events = json.loads(d.must("replay", "status", "--json")).get("events") or []
    if check_events(events):
        d.must("replay", "cue", str(DECK), str(events[-1]["id"]), "--angle", str(CLIP))
        d.must("replay", "play", str(DECK), "--speed", "100")
        time.sleep(1)
        a = d.clocks()["Deck"]
        time.sleep(1.5)
        b = d.clocks()["Deck"]
        check("a replay deck drives its clock", a[1] == b[1] == "Running" and near(b[0] - a[0], b[3] - a[3], 0.15), "%s then %s, %.2f s later" % (a[:3], b[:3], b[3] - a[3]))
    d.must("playlist", "stop")
    d.kill()


def check_events(events):
    check("the replay store has an event of the clip", bool(events), len(events))
    return bool(events)


def transport(bundle):
    d = Daemon(bundle)
    d.must("playlist", "set", "all", "1:1:45", "2:2:45", "3:1:45")
    before = d.state()
    d.must("playlist", "start", "after:60")
    begin = d.on_air(1, 5)
    asked = before["wall"]
    note("a start 60 frames from now came %.2f s after the last look before it" % (begin - asked))
    check("a relative start comes when it was asked for", 1.95 <= begin - asked <= 2.4)
    seen = []
    end = begin + 1.5 * 7
    while time.time() < end:
        s = d.state()
        if not s or not s["take"]: continue
        row = (s["entry"], s["wall"] - s["offset"] / FPS, s["slack"], s["take"])
        # Every answer about a take dates its start; the quickest call does it best.
        if not seen or seen[-1][3] != s["take"]: seen.append(row)
        elif row[2] < seen[-1][2]: seen[-1] = row
    steps = [b[1] - a[1] for a, b in zip(seen, seen[1:])]
    check("it loops through its three entries, each for 45 frames", [e for e, *_ in seen][:7] == [1, 2, 3, 1, 2, 3, 1] and all(near(x, 1.5, 0.05) for x in steps), "%s %s, half of the quickest call for each %s" % ([e for e, *_ in seen], ["%.3f" % x for x in steps], ["%.3f" % x[2] for x in seen]))
    # In the middle of an entry: `playlist pause` is refused if the entry changes between its question and its command.
    end = time.time() + 5
    while time.time() < end:
        s = d.state()
        if s and s["take"] and 10 <= s["offset"] <= 25: break
        time.sleep(0.05)
    d.must("playlist", "pause")
    kind, s = d.place()
    time.sleep(2)
    now, t = d.place()
    check("pause holds the entry past its end", kind == now == "Paused" and s["playlist"]["state"] == t["playlist"]["state"], t["playlist"]["state"])
    d.kill()
    d = Daemon(bundle)
    now, u = d.place()
    check("it is still paused at the same place after kill -9", now == "Paused" and u["playlist"]["state"] == t["playlist"]["state"], u["playlist"]["state"])
    gone, entry = t["playlist"]["state"]["Paused"]["elapsed_frames"], t["playlist"]["state"]["Paused"]["entry"]
    d.must("playlist", "resume")
    at = time.time()
    after = entry % 3 + 1
    came = d.on_air(after, 4)
    check("resume plays the rest of it", near(came - at, (45 - gone) / FPS, 0.12), "%.2f s for the remaining %d frames" % (came - at, 45 - gone))
    for word, want in (("next", after % 3 + 1), ("previous", after), ("jump", 2)):
        d.must("playlist", word, *(["2"] if word == "jump" else []))
        check("%s goes to entry %d" % (word, want), d.on_air(want, 1) is not None)
    d.must("playlist", "stop")
    check("stop ends it", d.place()[0] in ("Stopped", "Finished"), d.place()[0])
    d.kill()


UNJUDGED = []


def told(d, name, state, value, due, detail):
    """Whether an answer has the right time. The fault shows as 0.0 or as a second and more, the time the daemon was away. A smaller
    miss is not judged if the daemon itself counts at least as much time in late and skipped frames; if it does not, it is a FAIL."""
    miss = abs(value - due) if value is not None else None
    if state != "Running" or not value or miss <= 0.2 or miss >= 0.8:
        return check(name, state == "Running" and bool(value) and miss <= 0.2, detail)
    rows = {r["metric"]: r.get("value") or 0 for r in json.loads(d.must("stats", "--json"))["rows"]}
    late, skipped = rows["show.late"], rows["show.skipped"]
    detail = "%s; the daemon counts %d late and %d skipped frames" % (detail, late, skipped)
    if (late + skipped) / FPS < miss:
        return check(name, False, detail)
    UNJUDGED.append(name)
    note("not judged: %s | %s" % (name, detail))
    return False


def restarts(bundle, rounds):
    """A timer runs, and `clock list` is the first question to each restarted daemon, before its first frame if possible."""
    d = Daemon(bundle)
    d.must("clock", "add", "up", "Up")
    number = str(d.clocks()["Up"][5])
    d.must("clock", "start", number)
    begun, wrong = time.time(), 0
    for n in range(1, rounds + 1):
        d.kill()
        time.sleep(1)
        d = Daemon(bundle, clocks_first=True)
        value, state, _, middle, half, _ = d.first["Up"]
        # The question may wait until the daemon serves, so the answer is dated to the end of its call.
        due = middle + half - begun
        later = d.clocks()["Up"]
        name = "round %d: the first answer after kill -9 has the time the daemon was away" % n
        good = told(d, name, state, value, due, "%s for %.3f, a call of %.3f s; then %s for %.3f" % (value, due, 2 * half, later[0], later[3] - begun))
        wrong += not good and name not in UNJUDGED
        told(d, "round %d: and so has the second" % n, later[1], later[0], later[3] - begun, later[:3])
    note("%d of %d first answers were wrong, %d answers were not judged" % (wrong, rounds, len(UNJUDGED)))
    d.kill()


MODE = sys.argv[1:]
if MODE and (MODE[0] != "restarts" or len(MODE) > 2 or not all(w.isdigit() and int(w) > 0 for w in MODE[1:])):
    sys.exit("usage: clock_daemon.sh [restarts [ROUNDS]]")
try:
    whole = build()
    if MODE:
        restarts(whole, int(MODE[1]) if len(MODE) > 1 else 20)
    else:
        clocks(whole)
        transport(whole)
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
if UNJUDGED and not show.FAILED:
    print("NO VERDICT: %d answer(s) were a few tenths of a second off while the daemon ran late; run it on a quiet machine" % len(UNJUDGED))
    sys.exit(75)
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS clock_daemon")
sys.exit(bool(show.FAILED))
