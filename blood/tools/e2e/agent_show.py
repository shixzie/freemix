"""The jobs of agent_show.sh. An agent here is Code Mode programs in one `freemix-cli mcp`, and a client that chooses the
next one only by the codes and answers it gets. Camera pictures carry their number and each camera has its tone, so the
judge reads from the Program recording and the ISO files what really happened."""
import csv, glob, json, os, select, signal, statistics, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

check, WORK = rx.check, rx.WORK
# 90 is the title that agent_evaluation.py adds.
TITLE, TWIN, DECK, FEED = "92", "93", "95", WORK + "/feed"
ROWS = [("Ana", "1"), ("Bruno Largo", "22")]
GRANTS = ["graphics-read", "switch", "edit", "audio", "record", "replay"]


class Daemon(rx.Daemon):
    def launch(self):
        a = self.args
        if "--record-direct" in a:
            i = a.index("--record-direct")
            del a[i:i + 2]
        super().launch()

    def agent_call(self, method, **args):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.TOKEN)
        r = subprocess.run([rx.BIN + "/freemix-cli", "agent", "call", method, "-", "--control", f"127.0.0.1:{self.control}", "--grant", "graphics-read"],
                           input=json.dumps(args), capture_output=True, text=True, env=env, timeout=30)
        if r.returncode:
            raise SystemExit(f"{method}: {r.stderr[-600:]}")
        return json.loads(r.stdout)


class Agent:
    """One MCP session. A program that fails gives its error, as a client sees it."""

    def __init__(self, d, project):
        words = [w for g in GRANTS for w in ("--grant", g)]
        self.p = subprocess.Popen([rx.BIN + "/freemix-cli", "mcp", "--control", f"127.0.0.1:{d.control}", "--project", project, *words], stdin=subprocess.PIPE,
                                  stdout=subprocess.PIPE, stderr=open(WORK + "/agent.log", "a"), text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.TOKEN))
        self.n = 0
        self.ask("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "judge", "version": "1"}})
        self.say({"method": "notifications/initialized"})

    def say(self, body):
        self.p.stdin.write(json.dumps(dict(jsonrpc="2.0", **body)) + "\n")
        self.p.stdin.flush()

    def ask(self, method, params):
        self.n += 1
        self.say({"id": self.n, "method": method, "params": params})
        if not select.select([self.p.stdout], [], [], 60)[0]:
            raise SystemExit("the agent's server does not answer")
        return json.loads(self.p.stdout.readline())["result"]

    def run(self, code):
        """(True, returned value) or (False, error)."""
        got = self.ask("tools/call", {"name": "execute", "arguments": {"code": code}})
        data = got["structuredContent"]
        return (False, data) if got["isError"] else (True, data["result"])

    def must(self, name, code):
        good, got = self.run(code)
        if not good:
            check(name, False, json.dumps(got)[:700])
            raise SystemExit(1)
        return got

    def until(self, name, code, wanted, seconds=20):
        end = time.time() + seconds
        while not wanted(got := self.must(name, code)):
            if time.time() > end:
                check(name, False, got)
                raise SystemExit(1)
            time.sleep(0.1)
        return got

    def change(self, key, method, fields, first=""):
        """A program that reads the show and makes one change on what it read."""
        self.n += 1
        return (f"const s = await tools.show.get({{}}); {first}const r = await tools.{method}({{ {fields}{', ' if fields else ''}"
                f"project: s.project, log: s.log{'' if method == 'data.select' else ', revision: s.revision'}, retryKey: 'show.{key}.{self.n}' }}); return r;")

    def do(self, key, method, fields="", first="", fine=()):
        """Others change the show too: feeds, and whoever else is there. What may be sent again is: a
        revision_conflict, and what the answer calls retryable. `fine` has the
        reasons of a refusal that say the show already is as asked."""
        for _ in range(20):
            good, got = self.run(self.change(key, method, fields, first))
            if good or not (got["code"] == "revision_conflict" or got["retryable"] and not got["unknown"]):
                break
            time.sleep(0.1)
        if not good and got.get("reason") not in fine:
            check(f"{method} is accepted", False, json.dumps(got)[:700])
            raise SystemExit(1)
        return got

    def take(self, number):
        got = self.do("preview", "switcher.preview", f"input: '{number}'", fine=("preview_already_selected", "preview_equals_program"))
        if got.get("reason") != "preview_equals_program":
            self.do("cut", "switcher.cut")


def late(cam):
    """How many pictures the camera is behind the clock, read from the media server and not through the daemon."""
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-rtsp_transport", "tcp", "-i", f"rtsp://127.0.0.1:{rx.RTSP_PORT}/cam{cam}", "-frames:v", "1", "-vf", f"scale={rx.W}:{rx.H}:out_range=tv",
                          "-pix_fmt", "gray", "-f", "rawvideo", "-"], capture_output=True, timeout=30).stdout
    seen = rx.read_picture(raw) if len(raw) == rx.W * rx.H else None
    return None if not seen or seen[0] != cam else round((time.time() - rx.START) * rx.FPS) - seen[1]


def cameras():
    """A camera paces its sound by the clock, so one whose FFmpeg starts late stays late. Such a one is started again."""
    out = {c: rx.Camera(c) for c in rx.CAMS}
    time.sleep(3)
    for cam in out:
        for turn in range(4):
            behind = late(cam)
            if behind is not None and behind < 3 * rx.FPS:
                break
            print(f"  camera {cam} is {behind} pictures late at the media server; it is started again")
            out[cam].stop()
            out[cam] = rx.Camera(cam)
            time.sleep(3)
        else:
            raise SystemExit(f"test camera {cam} does not keep up on this machine")
    return list(out.values())


class Witness(threading.Thread):
    """Reads a camera from the media server as long as the show runs, and not through the daemon: how many pictures behind the
    clock does each one come? The senders, the media server and the machine show in that; the product does not."""

    def __init__(self, cam):
        super().__init__(daemon=True)
        self.cam, self.seen = cam, []
        self.p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-fflags", "nobuffer", "-rtsp_transport", "tcp", "-i", f"rtsp://127.0.0.1:{rx.RTSP_PORT}/cam{cam}", "-an",
                                   "-vf", f"scale={rx.W}:{rx.H}:out_range=tv", "-pix_fmt", "gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.start()

    def run(self):
        while len(raw := self.p.stdout.read(rx.W * rx.H)) == rx.W * rx.H:
            at, got = time.time(), rx.read_picture(raw)
            if got:
                self.seen.append((at, (at - rx.START) * rx.FPS - got[1]))

    def late(self, first, last):
        """What was wrong with the pictures of that time, or None. A live input keeps six pictures, 0.2 seconds."""
        seen = [(t, b) for t, b in list(self.seen) if first <= t <= last]
        if len(seen) < rx.FPS:
            return f"camera {self.cam} could not be followed at the media server"
        usual = statistics.median(b for _, b in seen)
        at, most = max(seen, key=lambda x: x[1])
        return f"camera {self.cam} came {most - usual:.0f} pictures later than usual to the media server, {at - first:.1f} s after it was live" if most - usual > 6 else None


class Queues(threading.Thread):
    """Once a second: how many pictures of each camera wait in the daemon, and on how many ticks it had none."""

    def __init__(self, d):
        super().__init__(daemon=True)
        self.d, self.rows, self.lost, self.giving, self.off = d, [], [], [], False
        self.start()

    def run(self):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.TOKEN)
        while not self.off:
            at = time.time()
            r = subprocess.run([rx.BIN + "/freemix-cli", "remote", f"127.0.0.1:{self.d.control}", "stats", "--json"], capture_output=True, text=True, env=env, timeout=30)
            if r.returncode == 0:
                rows = {(x["metric"], x.get("subject")): x.get("value") for x in json.loads(r.stdout)["rows"]}
                self.rows.append((at, {c: (rows.get(("input.pictures_waiting", str(c))) or 0, rows.get(("input.ticks_without_picture", str(c))) or 0) for c in (101, 102)}))
                self.giving.append((at, {c: rows.get(("input.giving_back", str(c))) or 0 for c in (101, 102)}))
                self.lost.append((at, time.time(), {c: rows.get(("input.pictures_dropped", str(c))) for c in (101, 102)}))
            time.sleep(max(0, at + 1 - time.time()))

    def drops(self, cam):
        """One (earliest, latest) for each picture that the daemon counted as dropped. Its statistics are up to a second old."""
        rows = [(asked, told, n[cam]) for asked, told, n in list(self.lost) if n[cam] is not None]
        return [(asked - 1, told) for (asked, _, a), (_, told, b) in zip(rows, rows[1:]) for _ in range(b - a)]

    def cuts(self, cam):
        """(when, from, to): the queue fell without running dry and stayed low, so the daemon threw pictures away. One
        low reading is only a tick that was read in the middle."""
        rows = [(t, *q[cam]) for t, q in list(self.rows)]
        return [(t, was, now) for (_, was, dry), (t, now, dry2), (_, after, _) in zip(rows, rows[1:], rows[2:]) if was - max(now, after) > 3 and dry2 == dry]

    def tell(self, cam, zero):
        rows, out = [(t, *q[cam]) for t, q in list(self.rows)], []
        for t, waiting, without in rows:
            if not out or abs(waiting - out[-1][1]) > 2 or without != out[-1][2]:
                out.append((round(t - zero, 1), waiting, without))
        return " ".join(f"{t}s:{w}/{n}" for t, w, n in out)


# Ticks between two pictures that the daemon drops to give delay back.
GIVE_BACK = 100


def unaccounted(steps, drops, asked, began, stopped):
    """Why a camera's file is not whole; empty if it is. The daemon may give delay back, one picture at a time and far
    apart, and only what it counted then is excused: each picture that the file lacks is one drop of its own, and each
    drop that surely fell into the recording is missing in the file. The first picture of the file lies between `asked` and `began`."""
    if any(step != 2 for _, step in steps):
        return "a repeat, or a step of more than one picture"
    if any(b[0] - a[0] < GIVE_BACK for a, b in zip(steps, steps[1:])):
        return f"two skipped pictures less than {GIVE_BACK} apart"
    left = sorted(drops)
    for i, _ in steps:
        at = next((d for d in left if d[0] <= began + (i + 1) / rx.FPS and d[1] >= asked + (i + 1) / rx.FPS), None)
        if at is None:
            return f"the daemon did not count the picture skipped at {i}"
        left.remove(at)
    sure = [d for d in left if d[0] >= began and d[1] <= stopped]
    return f"the daemon counted {len(sure)} more than the file lacks" if sure else ""


# Checks of pictures and sound that failed after a camera had come late: they say nothing about the product.
EXCUSED = []


def media(name, good, detail, witnesses, live, until):
    if not check(name, good, detail):
        why = [x for x in (w.late(live, until) for w in witnesses) if x]
        if why:
            EXCUSED.append((name, why))


def questions(d):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.OPERATOR, FM_EDITOR_TOKEN=rx.TOKEN)
    r = subprocess.run([sys.executable, "-B", "tools/e2e/agent_evaluation.py", rx.BIN + "/freemix-cli", f"127.0.0.1:{d.control}", "agent-evaluation.md"], env=env, capture_output=True, text=True, timeout=300)
    print("  " + (r.stdout + r.stderr).strip().replace("\n", "\n  "))
    check("the ten questions of agent-evaluation.md, in a show with real media", r.returncode == 0)


def pace(d):
    """What the daemon counts of its own frames. A show that waits for the disk or for a CPU loses pictures in every file."""
    rows = {r["metric"]: r.get("value") for r in json.loads(d.cli("stats", "--json").stdout)["rows"]}
    return f"the show ran {rows.get('show.late')} frames late and skipped {rows.get('show.skipped')}, longest work {rows.get('show.work_max')} us"


def dropped(d):
    """What the daemon says it dropped of each camera after its first picture was shown, and the most in one step."""
    rows = {(r["metric"], r.get("subject")): r.get("value") for r in json.loads(d.cli("stats", "--json").stdout)["rows"]}
    return "; ".join(f"camera {c}: {rows.get(('input.pictures_dropped', str(c)))} pictures, at most {rows.get(('input.largest_drop', str(c)))} in one step" for c in (101, 102))


def replay(d, a):
    """Refused for want of marks, the agent reads why, marks and captures. Then the replay goes on Program."""
    good, no = a.run(a.change("early", "replay.captureMarks", "name: 'Goal'"))
    check("a capture without marks is refused with a reason", not good and no["reason"] == "marks_missing" and no["unknown"] is False, json.dumps(no)[:300])
    before = len(d.status()["events"])
    if no["reason"] == "marks_missing":
        for turn in range(3):
            a.do("in", "replay.markIn")
            time.sleep(3)
            a.do("out", "replay.markOut")
            # A machine that is short of time can lose pictures. A refusal keeps the marks, so the second try tells late from lost.
            got = a.do("goal", "replay.captureMarks", "name: 'Goal'", fine=("media_missing",))
            if got.get("reason") != "media_missing":
                break
            time.sleep(1)
            again = a.do("goal", "replay.captureMarks", "name: 'Goal'", fine=("media_missing",))
            lost = again.get("reason") == "media_missing"
            print(f"  NOTE the capture was refused: {got['message']} A second later " + ("it still was: those pictures are lost, and the agent marks again" if lost else "it was accepted: they were only late"))
            if not lost:
                break
    events = d.status()["events"]
    check("after that refusal the agent marks and captures, once", len(events) == before + 1 and events[-1]["name"] == "Goal", [e["name"] for e in events])
    event = str(events[-1]["id"])
    a.until("the event is complete", f"const e = (await tools.replay.events({{}})).events; return e.find(x => x.event === '{event}').complete;", bool)
    a.do("cue", "replay.cue", f"deck: '{DECK}', event: '{event}', angle: '101'")
    time.sleep(2)
    a.take(DECK)
    a.do("play", "replay.play", f"deck: '{DECK}', speed: 100")
    state = a.until("the deck plays", f"return (await tools.replay.decks({{}})).decks.find(x => x.deck === '{DECK}');", lambda x: x["playing"])
    check("the daemon says that the agent's event plays", state["event"] == event and d.agent_call("show.get")["program"] == DECK, state)
    time.sleep(2)
    a.do("back", "replay.returnTo", f"deck: '{DECK}', to: '101'")


def iso(d, a, witnesses, queues, live):
    now = a.must("the ISO desk", "return await tools.iso.status({});")
    if now["state"] != "off" and not now["closing"]:
        # The launch began a take. The agent ends it, for one of its own.
        a.do("isostop", "iso.stop", f"run: '{now['run']}', take: '{now['take']}'")
        now = a.until("the first take ends", "return await tools.iso.status({});", lambda s: not s["closing"] and not s["pending"] and all(l["state"] != "recording" for l in s["lanes"]))
    held = set(glob.glob(f"{d.dir}/rec/**/*.mp4", recursive=True))
    asked = time.time()
    a.do("isostart", "iso.start", f"run: '{now['run']}', after: '{now['take']}'")
    took = a.until("every camera records", "return await tools.iso.status({});", lambda s: s["take"] != now["take"] and s["lanes"] and all(l["state"] == "recording" for l in s["lanes"]))
    began = time.time()
    time.sleep(5)
    stopped = time.time()
    a.do("isoend", "iso.stop", f"run: '{took['run']}', take: '{took['take']}'")
    a.until("the take is closed", "return await tools.iso.status({});", lambda s: not s["closing"] and not s["pending"] and all(l["state"] != "recording" for l in s["lanes"]))
    ended = time.time()
    behind, paced = {c: late(c) for c in (101, 102)}, pace(d)
    files = sorted(set(glob.glob(f"{d.dir}/rec/**/*.mp4", recursive=True)) - held)
    check("the agent's take has a file for each camera", len(files) == len(took["lanes"]) == 2, [os.path.basename(f) for f in files])
    first, last = (began - rx.START) * rx.FPS, (ended - rx.START) * rx.FPS
    # Statistics are a second old, and a cut takes two of them.
    time.sleep(2.5)
    for path in files:
        cam = int(os.path.basename(path)[3:6])
        cuts = [c for c in queues.cuts(cam) if c[0] >= began]
        for at, was, now in cuts:
            print(f"  the daemon cut the queue of camera {cam} from {was} to {now} pictures, {at - live:.0f} s after it was live")
        seen = [p for p in rx.file_numbers(path) if p]
        nums = [n for _, n in seen]
        steps = [(i, y[1] - x[1]) for i, (x, y) in enumerate(zip(seen, seen[1:])) if y[1] - x[1] != 1]
        why = unaccounted(steps, queues.drops(cam), asked, began, stopped)
        # A queue that was cut, or a file that jumped, before any camera came late is the daemon's own doing.
        first_sign = min([c[0] - 1 for c in cuts] + [began + i / rx.FPS for i, step in steps if step > 3] + [ended])
        media(f"{os.path.basename(path)} holds one camera, whole, at the time the agent recorded",
              len({c for c, _ in seen}) == 1 and len(nums) >= 4 * rx.FPS and not why and first - 90 < nums[0] and nums[-1] < last + 30,
              f"camera {seen[0][0] if seen else None}, {len(nums)} pictures {nums[:1]}..{nums[-1:]}, asked for {first:.0f}..{last:.0f}; at the media server the cameras were {behind} pictures late; steps other than 1: {steps[:12]} of {len(steps)}, the largest {max([s for _, s in steps], default=1)}; {why or str(len(steps)) + " given back, all counted by the daemon"}; {paced}", witnesses, live, first_sign)


def feed(d, a):
    """Row 2 of the feed is chosen, seen in the title, and shown. A twin that is typed by hand says what it must look like."""
    # The first question only has the row fetched; ready says when it is there.
    seen = a.until("a preview of the feed", "return await tools.data.preview({ mapping: 'strap', row: 1 });", lambda x: x["ready"])
    check("the agent sees the row before it is used", [f["value"] for f in seen["fields"]] == list(ROWS[1]), seen)
    a.do("select", "data.select", "mapping: 'strap', row: 1, run: f.run, input: m.input, generation: m.detail.generation, serial: m.detail.serial",
         "const f = await tools.data.mappings({}); const m = f.mappings.find(x => x.mapping === 'strap'); ")
    a.until("the title takes the row", f"return (await tools.titles.get({{ title: '{TITLE}' }})).fields.map(f => f.text ?? f.number);", lambda t: t[:2] == list(ROWS[1]))
    for number in (TITLE, "101", TWIN, "101"):
        a.take(number)
        time.sleep(2)


def fader(d, a):
    """The moment of the move, and how many pictures camera 101 was behind the clock then."""
    a.do("follow", "mixer.gain", "input: '101', gain_millidb: 0")
    a.take("101")
    time.sleep(3)
    behind = late(101)
    if behind is None:
        raise SystemExit("camera 101 cannot be read at the media server")
    time.sleep(1)
    at = time.time()
    a.do("down", "mixer.gain", "input: '101', gain_millidb: -12000")
    strip = a.must("the strip", "return (await tools.mixer.get({})).strips.find(s => s.input === '101');")
    check("the daemon has the fader where the agent put it", strip["gain_millidb"] == -12000, strip)
    time.sleep(3)
    return at, behind


def level(piece, hz, giving):
    """The tone's peak and the pitch it was measured at. FOR AS LONG AS the daemon gives delay back by running an input's sound
    one percent fast, and only while its statistics say that it does, the pitch may be up to 1.5 % off. This allowance goes
    when the sound keeps its pitch (f-source's sound repair); without a give-back the tone is measured at its own pitch alone."""
    near = [hz * (1 + i / 1000) for i in range(-15, 16)] if giving else [hz]
    return max((rx.tone(piece, x), x) for x in near)


def judge(path, moved, behind, witnesses, live, queues):
    pictures = rx.pictures(path)
    numbers = [p[1] if p else None for p in pictures]
    jumps = [i for i in range(1, len(numbers)) if numbers[i] is not None and numbers[i - 1] is not None and numbers[i] < numbers[i - 1] - rx.FPS]
    ran = []
    for i in jumps:
        end = i
        while end + 1 < len(numbers) and numbers[end + 1] is not None and 0 <= numbers[end + 1] - numbers[end] <= 1:
            end += 1
        ran.append((end - i + 1, len(set(numbers[i:end + 1])), pictures[i][0]))
    media("the recording shows camera 101 again, moving, after its live picture", any(n >= rx.FPS and k >= rx.FPS and cam == 101 for n, k, cam in ran), f"jumps back at {jumps}: {ran}", witnesses, live, moved + 3)

    holes, i = [], 0
    while i < len(numbers):
        end = i
        while end < len(numbers) and numbers[end] is None:
            end += 1
        if i and end - i >= rx.FPS:  # Before the first camera Program is black.
            holes.append((i, end))
        i = max(end, i) + 1
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-pix_fmt", "gray", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], capture_output=True).stdout
    size = rx.W * rx.H
    stills = [raw[(a + b) // 2 * size:((a + b) // 2 + 1) * size] for a, b in holes]
    apart = lambda x, y: sum(abs(p - q) > 40 for p, q in zip(x, y))
    check("Program showed two titles", len(stills) == 2, holes)
    if len(stills) == 2:
        ink = sum(p > 60 for p in stills[1])
        check("the title filled by the feed looks like the one typed by hand", ink > 200 and apart(*stills) <= ink // 50, f"{apart(*stills)} pixels differ of {ink}")

    # The number in a live picture is the time it was made, and it reaches the file only after the camera's delay, which
    # may be up to three seconds. The fader works on the sound at once, so its place in the file is that delay earlier.
    target = (moved - rx.START) * rx.FPS
    at = min((i for i, n in enumerate(numbers) if n is not None), key=lambda i: abs(numbers[i] - target))
    sound = rx.sound(path)
    said = []
    for sec in (-1.5, 1.5):
        start = int((at / rx.FPS + sec - behind / rx.FPS) * 48000)
        # Statistics are read once a second and up to a second old.
        giving = max((n[101] for t, n in queues.giving if moved + sec - 1 <= t <= moved + sec + 1.5), default=0)
        said.append((*level(sound[start:start + 24000], rx.CAMS[101], giving), giving))
    (loud, high, before), (low, high2, after) = said
    ratio = low / max(loud, 1e-9)
    media("the camera's tone in the recording is 12 dB lower after the agent's move", loud > 0.05 and 0.237 < ratio < 0.266,
          f"camera {behind} pictures late; {loud:.4f} before, {low:.4f} after, {ratio:.4f} times; 12 dB is 0.2512; measured at {high:.1f} and {high2:.1f} Hz, "
          f"the daemon was giving back {before} and {after} pictures", witnesses, live, moved + 3)


def main():
    os.makedirs(WORK + "/music", exist_ok=True)
    os.makedirs(FEED, exist_ok=True)
    with open(FEED + "/rows.csv", "w", newline="") as f:
        csv.writer(f).writerows([("name", "score"), *ROWS])
    mtx = server(WORK, rx.CONFIG)
    cams, witnesses = [], []
    d = None
    try:
        cams = cameras()
        witnesses = [Witness(c) for c in (101, 102)]
        d = Daemon("show")
        show = d.agent_call("show.get")
        a = Agent(d, show["project"])
        for title in (TITLE, TWIN):
            a.do("title", "designs.create", f"title: '{title}', name: 'Strap {title}', preset: 'lower_third', width: 1920, height: 1080")
        fields = d.agent_call("titles.get", title=TITLE)["fields"]
        ids = [f["field"] for f in fields if f["kind"] == "text"][:2]
        a.do("type", "titles.setFields", f"title: '{TWIN}', titleRevision: '{d.agent_call('titles.get', title=TWIN)['titleRevision']}', fields: {json.dumps([{'field': i, 'text': t} for i, t in zip(ids, ROWS[1])])}")
        a.do("deck", "inputs.add", f"input: '{DECK}', name: 'Replay A', source: 'replay'")
        a.p.kill()
        check("the daemon ends in order", d.stop() == 0)
        with open(WORK + "/feeds.json", "w") as f:
            json.dump({"version": 1, "sources": [{"id": "sheet", "file": {"root": FEED, "path": "rows.csv"}, "format": "csv", "interval_ms": 200, "stale_ms": 4000}],
                       "titles": [{"id": "strap", "source": "sheet", "input": int(TITLE), "row": 0, "fields": [{"field": int(i), "column": c, "kind": "text"} for i, c in zip(ids, ("name", "score"))]}]}, f)
        os.chmod(WORK + "/feeds.json", 0o600)
        record = f"{d.dir}/out/program.mp4"
        d.args += ["--data-feeds", WORK + "/feeds.json", "--record-program", record, "--record-on-start"]
        d.launch()
        allow = lambda: d.do("replay", "set", "--sources", "101", "--retention", "600")
        given = allow()
        if "the show changed first" in given.stdout + given.stderr:
            # Something else was being applied as the show came up. The answer says to ask again, once.
            print("  the show changed under the operator's first try")
            given = allow()
        check("the operator lets camera 101 be replayed", given.returncode == 0)
        queues = Queues(d)
        a = Agent(d, show["project"])
        a.until("the cameras are live", "return (await tools.inputs.list({ limit: 20 })).items.filter(i => i.id === '101' || i.id === '102').map(i => i.offline || i.preparing);", lambda x: x == [False, False], 40)
        live = time.time()
        a.take("101")
        if os.environ.get("FM_SHOW_PAUSE") == "1":
            # To see that late cameras give no verdict: the media server stands still twice.
            for _ in range(2):
                time.sleep(1)
                mtx.send_signal(signal.SIGSTOP)
                time.sleep(0.4)
                mtx.send_signal(signal.SIGCONT)
        time.sleep(max(0, live + 6 - time.time()))
        replay(d, a)
        time.sleep(1)
        iso(d, a, witnesses, queues, live)
        feed(d, a)
        moved, behind = fader(d, a)
        print("  at the end " + pace(d))
        print("  the daemon dropped, " + dropped(d))
        queues.off = True
        for w in witnesses:
            print(f"  camera {w.cam} at the media server: " + (w.late(live, time.time()) or "always on time"))
            print(f"  camera {w.cam} in the daemon, pictures waiting/ticks without one: " + queues.tell(w.cam, live))
        a.p.stdin.close()
        check("the agent's server ends with its client", a.p.wait(20) == 0)
        ask = os.environ.get("FM_SHOW_QUESTIONS", "1") == "1"
        check("the daemon ends in order after the show", d.stop() == 0)
        judge(record, moved, behind, witnesses, live, queues)
        if ask:
            d.args = [x for x in d.args if x not in ("--record-program", record, "--record-on-start")]
            d.launch()
            questions(d)
            check("and once more in order", d.stop() == 0)
    finally:
        for w in witnesses:
            w.p.kill()
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    if rx.FAILED and set(rx.FAILED) == {name for name, _ in EXCUSED}:
        print("NO VERDICT: the cameras were sent late: " + "; ".join(sorted({w for _, why in EXCUSED for w in why})))
        sys.exit(75)
    sys.exit(1 if rx.FAILED else 0)


main()
