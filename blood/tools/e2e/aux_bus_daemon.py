"""See aux_bus_daemon.sh."""
import array, atexit, copy, glob, json, math, os, signal, socket, subprocess, sys, time, urllib.request
from take_position import recorded_seconds

BIN, WORK, OPERATOR, VIEWER, ADMIN = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER", "ADMIN"))
RATE, LETTERS, SECONDS = 48000, "ABCDEFG", 240
SILENT, NEAR = -90.0, 0.1
WRONG = os.environ.get("FM_AUX_WRONG", "")      # a red run on purpose: one rule of `Desk` is wrong. pan, pre, mute, bus or undo
PAUSE = os.environ.get("FM_AUX_PAUSE", "")      # stops the daemon for a second in one window, to see NO VERDICT
# input: (tone left, tone right, their level in dB). Multiples of 100 Hz, see `fold`.
TONES = {51: (500, 700, -20.0), 52: (1100, 1300, -22.0), 53: (1900, 2300, -24.0), 54: (3100, 3700, -26.0)}


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


db = lambda v: 20 * math.log10(v) if v > 0 else -math.inf
linear = lambda d: 10 ** (d / 20)


# ---- What the mixer should do, written from its documented rules and not from its code -----------------------------
class Desk:
    """A strip's sound passes its fader, an equal-power pan that is 0 dB in the middle, and a balance that turns one side
    down in a straight line. An aux takes it after the fader, or before it with `pre`, at the send's level. The bus has a
    fader and a mute of its own. A project bus is Program (after the Master fader) times the faders on the way to it."""

    def __init__(self):
        self.strips = {n: {"gain": 0.0, "mute": False, "pan": 0.0, "balance": 0.0, "master": True, "sends": {}} for n in TONES}
        self.aux = {a: {"gain": 0.0, "mute": False, "name": "Bus " + a} for a in LETTERS}
        self.bus = {1: {"gain": 0.0, "mute": False}, 2: {"gain": 0.0, "mute": False}}
        self.master = {"gain": 0.0, "mute": False}

    def fader(self, row):
        return 0.0 if row["mute"] else linear(row["gain"])

    def sides(self, strip):
        turn = (strip["pan"] / 100 + 1) * math.pi / 4
        pan = (math.sqrt(2) * math.cos(turn), math.sqrt(2) * math.sin(turn)) if WRONG != "pan" else (1 - max(strip["pan"], 0) / 100, 1 + min(strip["pan"], 0) / 100)
        lean = strip["balance"] / 100
        balance = (1 - max(lean, 0), 1 + min(lean, 0))
        return [p * b * linear(strip["gain"]) for p, b in zip(pan, balance)]

    def level(self, track, side, number):
        """Of the tone on `side` of strip `number`, on the same side of the track."""
        strip = self.strips[number]
        if strip["mute"]:
            return 0.0
        tone = linear(TONES[number][2])
        after = self.sides(strip)[side]
        if track in LETTERS:
            send = strip["sends"].get(track)
            if not send:
                return 0.0
            if WRONG == "mute" and self.aux[track]["mute"]:
                return tone * linear(send[0]) * after
            return tone * linear(send[0]) * (1.0 if send[1] and WRONG != "pre" else after) * self.fader(self.aux[track])
        out = tone * after * self.fader(self.master) if strip["master"] else 0.0
        if track == "Output 3" and WRONG != "bus":
            out *= self.fader(self.bus[1])
        if track == "Output 2":
            out *= self.fader(self.bus[1]) * self.fader(self.bus[2])
        return out

    def wanted(self, track, side, hz):
        for number, tones in TONES.items():
            if tones[side] == hz:
                return self.level(track, side, number)
        return 0.0          # a tone of the other side stays on its side


TRACKS = [("Mix", "master")] + [("Aux " + a, "aux:" + a) for a in LETTERS] + [("Output 2", "output:2"), ("Output 3", "output:3")]
desk = Desk()
# Each aux has a strip, a level and a tap that no other aux has. 51 is on every second one, 54 is not on Master.
for number, sends in {51: {"A": (0.0, False), "C": (-3.0, False), "E": (-9.0, True), "G": (3.0, False)}, 52: {"B": (-6.0, False), "C": (0.0, False), "F": (-12.0, True)},
                      53: {"D": (0.0, True), "E": (-1.5, False)}, 54: {"F": (2.0, False), "G": (-4.5, True), "A": (-7.0, False)}}.items():
    desk.strips[number]["sends"] = sends
desk.strips[54]["master"] = False
desk.strips[52]["gain"] = -4.0

# ---- The project ----------------------------------------------------------------------------------------------------
bundle = WORK + "/buses.freemix"
os.makedirs(os.environ["XDG_STATE_HOME"], mode=0o700, exist_ok=True)
subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
os.makedirs(bundle + "/assets")
with open(bundle + "/project.json") as f:
    whole = json.load(f)
p = whole["project"]
row = next(i for i in p["inputs"] if i["id"]["value"] == 1)
strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
row["kind"] = "Color"
for number, (left, right, level) in TONES.items():
    waves = "|".join("%.9f*sin(2*PI*%d*t)" % (linear(level), hz) for hz in (left, right))
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "aevalsrc='%s':s=%d:d=%d" % (waves, RATE, SECONDS), "-c:a", "pcm_s24le", "%s/assets/tone%d.wav" % (bundle, number)], check=True)
    p["inputs"].append(dict(copy.deepcopy(row), id={"value": number}, name="Tones %d" % number, kind={"Media": {"asset_uri": "asset://tone%d.wav" % number}}))
    mine, now = copy.deepcopy(strip), desk.strips[number]
    mine["input"] = {"value": number}
    mine["state"].update(follow_video=False, muted=False, gain=int(now["gain"] * 1000))
    mine["state"]["sends"]["master"] = now["master"]
    for letter, (gain, pre) in now["sends"].items():
        mine["state"]["sends"]["aux"][LETTERS.index(letter)].update(enabled=True, level_millidb=int(gain * 1000), tap="PreFader" if pre else "PostFader")
    p["input_audio_strips"].append(mine)
p["audio_buses"] = [{"id": {"value": 1}, "name": "Main", "sends": [{"destination": {"value": 2}}]}, {"id": {"value": 2}, "name": "Foyer", "sends": []}]
for out in p["outputs"]:
    out["audio_source"] = {"value": 2 if out["id"]["value"] == 2 else 1}
p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
with open(bundle + "/project.json", "w") as f:
    json.dump(whole, f)


# ---- The daemon -----------------------------------------------------------------------------------------------------
class Show:
    """One run of the daemon, with one take. `marks` are the windows in it, each with the desk as it was."""
    running = None

    def __init__(self, name):
        self.name, self.marks, self.serial = name, [], 0
        self.out = "%s/%s" % (WORK, name)
        os.makedirs(self.out)
        held = [socket.socket() for _ in range(2)]
        for s in held:
            s.bind(("127.0.0.1", 0))
        self.http, self.control = [s.getsockname()[1] for s in held]
        for s in held:
            s.close()
        words = [BIN + "/freemixd", "serve", bundle, "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control, "--native-media",
                 "--record-program", self.out + "/take.mkv", "--record-on-start", "--record-track-codec", "pcm"]
        for title, source in TRACKS:
            words += ["--record-track", "%s=%s" % (title, source)]
        self.log = open(self.out + "/daemon.log", "w")
        self.daemon = subprocess.Popen(words, stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log,
                                       env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN))
        Show.running = self
        end = time.monotonic() + 90
        while (now := self.recorded()) < 4 and time.monotonic() < end and self.daemon.poll() is None:
            time.sleep(0.3)
        check("%s: the daemon records" % name, now >= 4, "" if self.daemon.poll() is None else self.tail())

    def tail(self):
        return open(self.out + "/daemon.log").read()[-900:]

    def status(self):
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + VIEWER})
        try:
            whole = json.load(urllib.request.urlopen(q, timeout=10))
            return whole, next(r for r in whole["destinations"] if r["kind"] == "recorder")
        except (OSError, ValueError, KeyError, StopIteration):
            return None

    def recorded(self):
        """How long the file is, in seconds, or 0 without an answer."""
        now = self.status()
        return recorded_seconds(now[1]) if now else 0

    def lost(self):
        """What the daemon says it did not get done: (holes in the sound so far, what puts all later sound out of its place)."""
        end = time.monotonic() + 30
        while not (now := self.status()) and time.monotonic() < end:
            time.sleep(0.1)
        check("%s: the media report answers" % self.name, now is not None)
        whole, take = now
        holes = {"ticks dropped": take["dropped"], "silent ticks": take["silent"], "inputs short of sound": sum(r["underruns"] for r in whole["inputs"])}
        return holes, {"ticks cut": take["cut"], "ticks missing": take["missing"], "ticks the disk lost": (take.get("recording") or {}).get("lost_frames", 0)}

    def cli(self, *words):
        r = subprocess.run([BIN + "/freemix-cli", *words], capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN))
        check("%s: %s" % (self.name, " ".join(words[:1] + words[2:])[:110]), r.returncode == 0, (r.stderr or r.stdout).strip()[-300:] if r.returncode else "")
        return r.stdout

    def mixer(self, *words):
        """Every mixer change sets an absolute value, so nothing here adds up."""
        return self.cli("remote", "127.0.0.1:%d" % self.control, "mixer", *words)

    def undo(self):
        at = "127.0.0.1:%d" % self.control
        now = json.loads(self.cli("agent", "call", "show.get", "{}", "--control", at))
        check("%s: there is an edit to undo" % self.name, now["undoDepth"] > 0 and now["nextUndo"], now)
        self.serial += 1
        guards = dict(edit=now["nextUndo"], project=now["project"], log=now["log"], revision=now["revision"], retryKey="undo-%s-%d" % (self.name, self.serial))
        self.cli("agent", "call", "history.undo", json.dumps(guards), "--control", at, "--project", now["project"], "--grant", "history")

    def listen(self, what):
        """A second of the take that begins a second and a half after the last change, and ends before the next one."""
        before, _ = self.lost()
        end = time.monotonic() + 30
        while not (now := self.recorded()) and time.monotonic() < end:      # no answer is no time: the wrong second would be judged
            time.sleep(0.1)
        check("%s: the media report tells the time" % self.name, now > 0)
        start = now + 1.5
        end = time.monotonic() + 120
        paused = not PAUSE or len(self.marks) != 1
        while (now := self.recorded()) < start + 1.5 and time.monotonic() < end and self.daemon.poll() is None:
            if not paused and now >= start + 0.2:
                self.daemon.send_signal(signal.SIGSTOP)
                time.sleep(1)
                self.daemon.send_signal(signal.SIGCONT)
                paused = True
            time.sleep(0.1)
        check("%s: the take goes on" % self.name, now >= start + 1.5)
        holes, moved = self.lost()
        why = ["%d %s" % (n - before[k], k) for k, n in holes.items() if n > before[k]] + ["%d %s" % (n, k) for k, n in moved.items() if n]
        if start + 12 > SECONDS:
            why.append("the tones were nearly over")
        self.marks.append((what, start, copy.deepcopy(desk), why))

    def rows(self):
        """What `mixer list` says about the buses: {("aux", "A"): the line}."""
        text = self.mixer("list")
        return {tuple(line.split()[:2]): line for line in text.splitlines() if line.split()[0] in ("aux", "bus")}

    def agrees(self, when):
        rows = self.rows()
        for letter, now in desk.aux.items():
            want = ("name=%s " % json.dumps(now["name"], ensure_ascii=False), " mute=%s" % ("on" if now["mute"] else "off"))
            line = rows.get(("aux", letter), "")
            check("%s: the desk shows aux %s %s" % (when, letter, now["name"]), all(w in line for w in want) and gain_of(line) == now["gain"], line)
        for number, now in desk.bus.items():
            check("%s: the desk shows bus %d" % (when, number), gain_of(rows.get(("bus", str(number)), "")) == now["gain"], rows.get(("bus", str(number)), ""))

    def stop(self):
        self.daemon.send_signal(signal.SIGTERM)
        code = self.daemon.wait(60)
        Show.running = None
        check("%s: the daemon ends cleanly" % self.name, code == 0, "" if code == 0 else self.tail())

    def judge(self):
        """Every tone on both sides of every track, in every window."""
        takes = glob.glob(self.out + "/take*.mkv")
        check("%s: one take" % self.name, len(takes) == 1, takes)
        names = json.loads(subprocess.run(["ffprobe", "-v", "error", "-select_streams", "a", "-show_entries", "stream=channels:stream_tags=title", "-of", "json", takes[0]], capture_output=True, check=True).stdout)["streams"]
        titles = [s.get("tags", {}).get("title") for s in names]
        check("%s: a track for each bus" % self.name, titles[1:] == [t for t, _ in TRACKS] and all(s["channels"] == 2 for s in names), titles)
        sound = {}
        for k, (title, _) in enumerate(TRACKS):
            raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", takes[0], "-map", "0:a:%d" % (k + 1), "-f", "f32le", "-ac", "2", "-ar", str(RATE), "-"], capture_output=True, check=True).stdout
            sound[title] = array.array("f", raw)
        everything = sorted(hz for l, r, _ in TONES.values() for hz in (l, r))
        for what, start, then, why in self.marks:
            worst, loudest, heard, bad = 0.0, -math.inf, 0, []
            first = round(start * RATE)     # once: both ends cut on their own can lose a sample
            for title, x in sound.items():
                track = title[4:] if title.startswith("Aux ") else title
                for side in (0, 1):
                    part = x[2 * first + side:2 * (first + RATE) + side:2]
                    if len(part) != RATE:
                        bad.append(("%s: a second of %s" % (what, title), len(part)))
                        continue
                    part = fold(part)
                    for hz in everything:
                        got, want = tone(part, hz), db(then.wanted(track, side, hz))
                        where = "%s: %d Hz on the %s side of %s" % (what, hz, ("left", "right")[side], title)
                        if want == -math.inf:
                            loudest = max(loudest, got)
                            if got >= SILENT: bad.append((where + " is silent", "%.2f dBFS" % got))
                        else:
                            heard += 1
                            worst = max(worst, abs(got - want))
                            if abs(got - want) > NEAR: bad.append((where + " is at %.2f dBFS" % want, "%.2f dBFS" % got))
            if bad and why:             # the machine was short of time in this very window, and the daemon says so
                UNJUDGED.append("%s (%s; %s | %s)" % (what, ", ".join(why), *bad[0]))
                continue
            if bad:
                check(bad[0][0], False, bad[0][1])
            if why:
                UNHEARD.append("%s (%s)" % (what, ", ".join(why)))
            check("%s: %d tones at their calculated level, everything else silent" % (what, heard), heard >= 8, "at most %.3f dB off, the loudest wrong tone at %.1f dBFS" % (worst, loudest))


UNJUDGED, UNHEARD = [], []       # windows without a verdict, and those that passed though the daemon reports lost sound


def gain_of(line):
    return next((float(w[5:]) for w in line.split() if w.startswith("gain=")), None)


PERIOD = RATE // 100                           # every tone is a multiple of 100 Hz
TURN = {hz: [(math.sin(2 * math.pi * hz * i / RATE), math.cos(2 * math.pi * hz * i / RATE)) for i in range(PERIOD)] for l, r, _ in TONES.values() for hz in (l, r)}


def fold(part):
    """The second as one period of 100 Hz. The sums over whole periods below stay exactly the same, with a hundredth of the work."""
    return [math.fsum(part[i::PERIOD]) for i in range(PERIOD)]


def tone(folded, hz):
    """Whole periods of every tone in one second: no tone leaks into the measure of another."""
    s = sum(v * a for v, (a, _) in zip(folded, TURN[hz]))
    c = sum(v * b for v, (_, b) in zip(folded, TURN[hz]))
    return max(db(2 * math.hypot(s, c) / RATE), -160.0)


def leave():
    if Show.running and Show.running.daemon.poll() is None:
        Show.running.daemon.kill()
        Show.running.daemon.wait()


atexit.register(leave)
for sign in (signal.SIGTERM, signal.SIGINT):
    signal.signal(sign, lambda *_: sys.exit(143))

# ---- The show -------------------------------------------------------------------------------------------------------
show = Show("first")
show.agrees("at the start")
show.listen("as the project says")

for k, letter in enumerate(LETTERS):            # all seven moved, each by its own amount, half of them up
    gain = (-1.0, 2.0, -3.5, 4.0, -5.25, 6.0, -7.0)[k]
    show.mixer("aux", letter, "gain", "%g" % gain)
    desk.aux[letter]["gain"] = gain
show.agrees("after the moves")
show.listen("every aux fader moved")

for letters in ("ACEG", "BDF"):                 # a muted bus is silent, its neighbours are not
    for letter in LETTERS:
        if desk.aux[letter]["mute"] != (letter in letters):
            desk.aux[letter]["mute"] = letter in letters
            show.mixer("aux", letter, "mute", "on" if letter in letters else "off")
    show.agrees("with %s muted" % letters)
    show.listen("aux %s muted" % ", ".join(letters))

for letter in "BDF":
    desk.aux[letter]["mute"] = False
    show.mixer("aux", letter, "mute", "off")
for k, letter in enumerate(LETTERS):
    desk.aux[letter]["name"] = ("Foldback", "Drums \u00e1", "Hall", "Stage left", "Press", "Lobby", "Truck")[k]
    show.mixer("aux", letter, "name", desk.aux[letter]["name"])
show.agrees("after the names")
show.listen("every aux renamed")

show.mixer("bus", "2", "gain", "-8")
desk.bus[2]["gain"] = -8.0
show.listen("project bus 2 moved: only output 2 follows")
show.mixer("bus", "1", "gain", "-3")
desk.bus[1]["gain"] = -3.0
show.listen("project bus 1 moved: outputs 2 and 3 follow, Master does not")
show.mixer("bus", "2", "mute", "on")
show.mixer("master", "gain", "-2")
desk.bus[2]["mute"], desk.master["gain"] = True, -2.0
show.listen("bus 2 muted and the Master fader moved: no aux follows")

show.mixer("strip", "51", "pan", "50")
show.mixer("strip", "52", "balance", "-40")
show.mixer("strip", "53", "pan", "-100")
desk.strips[51]["pan"], desk.strips[52]["balance"], desk.strips[53]["pan"] = 50.0, -40.0, -100.0
show.listen("one strip panned, one balanced, one hard left: pre-fader sends stay")

# An undo brings the old name back. The faders that were moved after that name, one of them of the same bus, stay where they are.
show.mixer("aux", "D", "name", "Wrong name")
check("the wrong name is on the desk", 'name="Wrong name" ' in show.rows()[("aux", "D")])
show.mixer("aux", "D", "gain", "1.5")
show.mixer("aux", "E", "gain", "-2")
if WRONG != "undo":
    desk.aux["D"]["gain"] = 1.5
desk.aux["E"]["gain"] = -2.0
show.undo()
show.agrees("after the undo")
show.listen("the undo of a name moves no fader")
show.stop()
show.judge()

again = Show("again")                           # the same project in a new daemon
again.agrees("after the restart")
again.listen("the restart keeps faders, mutes, pan and balance")
again.mixer("bus", "2", "mute", "off")
again.mixer("aux", "G", "gain", "0")
again.mixer("aux", "A", "name", "Late name")
again.mixer("aux", "A", "gain", "-2.5")
desk.bus[2]["mute"], desk.aux["G"]["gain"], desk.aux["A"]["gain"] = False, 0.0, -2.5
again.undo()
again.agrees("after the undo in the new daemon")
again.listen("the new daemon moves the same faders on")
again.stop()
again.judge()
print("  info the daemon reports lost sound in %d windows that passed%s" % (len(UNHEARD), ": " + "; ".join(UNHEARD) if UNHEARD else ""), flush=True)
if UNJUDGED:
    print("NO VERDICT: %d of %d windows were short of sound, all else passed: %s" % (len(UNJUDGED), len(show.marks) + len(again.marks), "; ".join(UNJUDGED)[:1500]), flush=True)
    sys.exit(75)
print("PASS %d windows of %d tracks" % (len(show.marks) + len(again.marks), len(TRACKS)), flush=True)
