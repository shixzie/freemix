"""The jobs of agent_show.sh. An agent here is Code Mode programs in one `freemix-cli mcp`, and a client that chooses the
next one only by the codes and answers it gets. Camera pictures carry their number and each camera has its tone, so the
judge reads from the Program recording and the ISO files what really happened."""
import csv, glob, json, os, select, subprocess, sys, time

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


def questions(d):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=rx.OPERATOR, FM_EDITOR_TOKEN=rx.TOKEN)
    r = subprocess.run([sys.executable, "-B", "tools/e2e/agent_evaluation.py", rx.BIN + "/freemix-cli", f"127.0.0.1:{d.control}", "agent-evaluation.md"], env=env, capture_output=True, text=True, timeout=300)
    print("  " + (r.stdout + r.stderr).strip().replace("\n", "\n  "))
    check("the ten questions of agent-evaluation.md, in a show with real media", r.returncode == 0)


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


def iso(d, a):
    now = a.must("the ISO desk", "return await tools.iso.status({});")
    if now["state"] != "off" and not now["closing"]:
        # The launch began a take. The agent ends it, for one of its own.
        a.do("isostop", "iso.stop", f"run: '{now['run']}', take: '{now['take']}'")
        now = a.until("the first take ends", "return await tools.iso.status({});", lambda s: not s["closing"] and not s["pending"] and all(l["state"] != "recording" for l in s["lanes"]))
    held = set(glob.glob(f"{d.dir}/rec/**/*.mp4", recursive=True))
    a.do("isostart", "iso.start", f"run: '{now['run']}', after: '{now['take']}'")
    took = a.until("every camera records", "return await tools.iso.status({});", lambda s: s["take"] != now["take"] and s["lanes"] and all(l["state"] == "recording" for l in s["lanes"]))
    began = time.time()
    time.sleep(5)
    a.do("isoend", "iso.stop", f"run: '{took['run']}', take: '{took['take']}'")
    a.until("the take is closed", "return await tools.iso.status({});", lambda s: not s["closing"] and not s["pending"] and all(l["state"] != "recording" for l in s["lanes"]))
    ended = time.time()
    behind = {c: late(c) for c in (101, 102)}
    files = sorted(set(glob.glob(f"{d.dir}/rec/**/*.mp4", recursive=True)) - held)
    check("the agent's take has a file for each camera", len(files) == len(took["lanes"]) == 2, [os.path.basename(f) for f in files])
    first, last = (began - rx.START) * rx.FPS, (ended - rx.START) * rx.FPS
    for path in files:
        seen = [p for p in rx.file_numbers(path) if p]
        nums = [n for _, n in seen]
        check(f"{os.path.basename(path)} holds one camera, whole, at the time the agent recorded",
              len({c for c, _ in seen}) == 1 and len(nums) >= 4 * rx.FPS and nums == list(range(nums[0], nums[0] + len(nums))) and first - 90 < nums[0] and nums[-1] < last + 30,
              f"camera {seen[0][0] if seen else None}, {len(nums)} pictures {nums[:1]}..{nums[-1:]}, asked for {first:.0f}..{last:.0f}; at the media server the cameras were {behind} pictures late")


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
    a.do("follow", "mixer.gain", "input: '101', gain_millidb: 0")
    a.take("101")
    time.sleep(3)
    at = time.time()
    a.do("down", "mixer.gain", "input: '101', gain_millidb: -12000")
    strip = a.must("the strip", "return (await tools.mixer.get({})).strips.find(s => s.input === '101');")
    check("the daemon has the fader where the agent put it", strip["gain_millidb"] == -12000, strip)
    time.sleep(3)
    return at


def judge(path, moved):
    pictures = rx.pictures(path)
    numbers = [p[1] if p else None for p in pictures]
    jumps = [i for i in range(1, len(numbers)) if numbers[i] is not None and numbers[i - 1] is not None and numbers[i] < numbers[i - 1] - rx.FPS]
    ran = []
    for i in jumps:
        end = i
        while end + 1 < len(numbers) and numbers[end + 1] is not None and 0 <= numbers[end + 1] - numbers[end] <= 1:
            end += 1
        ran.append((end - i + 1, len(set(numbers[i:end + 1])), pictures[i][0]))
    check("the recording shows camera 101 again, moving, after its live picture", any(n >= rx.FPS and k >= rx.FPS and cam == 101 for n, k, cam in ran), f"jumps back at {jumps}: {ran}")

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

    # The number in a live picture is the time it was made, so the fader's moment has a place in the file.
    target = (moved - rx.START) * rx.FPS
    at = min((i for i, n in enumerate(numbers) if n is not None), key=lambda i: abs(numbers[i] - target))
    sound = rx.sound(path)
    part = lambda sec: rx.tone(sound[int((at / rx.FPS + sec) * 48000):int((at / rx.FPS + sec + 0.5) * 48000)], rx.CAMS[101])
    loud, low = part(-1.5), part(1.5)
    ratio = low / max(loud, 1e-9)
    check("the camera's tone in the recording is 12 dB lower after the agent's move", loud > 0.05 and 0.237 < ratio < 0.266, f"{loud:.4f} before, {low:.4f} after, {ratio:.4f} times; 12 dB is 0.2512")


def main():
    os.makedirs(WORK + "/music", exist_ok=True)
    os.makedirs(FEED, exist_ok=True)
    with open(FEED + "/rows.csv", "w", newline="") as f:
        csv.writer(f).writerows([("name", "score"), *ROWS])
    mtx = server(WORK, rx.CONFIG)
    cams = []
    d = None
    try:
        cams = cameras()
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
        check("the operator lets camera 101 be replayed", d.do("replay", "set", "--sources", "101", "--retention", "600").returncode == 0)
        a = Agent(d, show["project"])
        a.until("the cameras are live", "return (await tools.inputs.list({ limit: 20 })).items.filter(i => i.id === '101' || i.id === '102').map(i => i.offline || i.preparing);", lambda x: x == [False, False], 40)
        a.take("101")
        time.sleep(6)
        replay(d, a)
        time.sleep(1)
        iso(d, a)
        feed(d, a)
        moved = fader(d, a)
        a.p.stdin.close()
        check("the agent's server ends with its client", a.p.wait(20) == 0)
        ask = os.environ.get("FM_SHOW_QUESTIONS", "1") == "1"
        check("the daemon ends in order after the show", d.stop() == 0)
        judge(record, moved)
        if ask:
            d.args = [x for x in d.args if x not in ("--record-program", record, "--record-on-start")]
            d.launch()
            questions(d)
            check("and once more in order", d.stop() == 0)
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    sys.exit(1 if rx.FAILED else 0)


main()
