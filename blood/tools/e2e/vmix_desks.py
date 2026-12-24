"""One run of vmix_desks.sh. What a function did is judged from outside: by the numbers in the pictures that
Program shows and that files hold, by what the camera was sent and by what the page server was asked."""
import glob, http.server, json, os, re, socket, struct, subprocess, sys, threading, time, urllib.request
import xml.etree.ElementTree as ET

sys.path.insert(0, "tools/e2e")
import vmix_client as vmix
from vmix_client import Line, check

# The cameras, the pictures and the daemon of replay_export.py, whose own cases must not run here.
with open("tools/e2e/replay_export.py") as f:
    check('\nif __name__ == "__main__":\n' in f.read(), "replay_export.py can be imported")
import replay_export as rig

BIN, WORK, FPS = rig.BIN, rig.WORK, rig.FPS
DONE = b"FUNCTION OK Completed\r\n"
DECK_A, DECK_B, PAGE, MOVIE, TITLE, BOXES = 201, 202, 30, 40, 50, 60


def passed(text):
    print("PASS " + text, flush=True)


def until(what, test, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    check(False, what, test())


class Camera:
    """A simulated PTZ camera. It speaks VISCA over IP: eight bytes of header, then one command."""

    def __init__(self):
        self.sock, self.told = socket.socket(socket.AF_INET, socket.SOCK_DGRAM), []
        self.sock.bind(("127.0.0.1", 0))
        self.port = self.sock.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            data, peer = self.sock.recvfrom(1024)
            kind, size, serial = struct.unpack(">HHI", data[:8])
            body = data[8:8 + size]
            if kind == 0x0200:
                self.sock.sendto(struct.pack(">HHI", 0x0201, 1, serial) + b"\x01", peer)
            elif kind == 0x0100:
                self.told.append(body)
                for reply in (b"\x90\x41\xff", b"\x90\x51\xff"):
                    self.sock.sendto(struct.pack(">HHI", 0x0111, len(reply), serial) + reply, peer)
            elif kind == 0x0110:
                self.sock.sendto(struct.pack(">HHI", 0x0111, 4, serial) + b"\x90\x50\x02\xff", peer)


class Pages(http.server.BaseHTTPRequestHandler):
    asked = []

    def do_GET(self):
        Pages.asked.append(self.path)
        colour = {"/red": "#e00000", "/blue": "#0000e0"}.get(self.path)
        body = f"<!doctype html><body style='margin:0;background:{colour}'>".encode() if colour else b""
        self.send_response(200 if colour else 404)
        self.send_header("Content-Type", "text/html")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def log_message(self, *_):
        pass


def add_inputs(bundle, page):
    path = bundle + "/project.json"
    whole = json.load(open(path))
    p = whole["project"]
    row0 = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    strip0 = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for number, name, kind in ((DECK_A, "Replay A", "Replay"), (DECK_B, "Replay B", "Replay"),
                               (PAGE, "Page", {"NetworkStream": {"config": {"url": page, "transport": "Auto", "reconnect_attempts": 0}}}),
                               (MOVIE, "Movie", {"Media": {"asset_uri": "asset://count.mp4", "playback": {"end_action": "Loop"}}})):
        row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
        row.update(id={"value": number}, name=name, kind=kind)
        strip["input"] = {"value": number}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    scene = max([s["id"]["value"] for s in p["scenes"]], default=0) + 1
    box = lambda n, x, w: {"id": {"value": n}, "name": f"Box {n}", "source": {"Input": {"id": {"value": 101}}}, "enabled": True, "z_order": n,
                           "geometry": {"translation_x": x, "translation_y": 0, "width": w, "height": rig.H}}
    p["scenes"].append({"id": {"value": scene}, "name": "Boxes", "layers": [box(1, 0, rig.W), box(2, rig.W // 2, rig.W // 2)]})
    row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
    row.update(id={"value": BOXES}, name="Boxes", kind={"Scene": {"scene_id": {"value": scene}, "audio_source": None}})
    strip["input"] = {"value": BOXES}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["replay"].update(sources=[{"value": 101}, {"value": 102}], retention_seconds=120)
    json.dump(whole, open(path, "w"))
    os.makedirs(bundle + "/assets", exist_ok=True)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"testsrc=s={rig.W}x{rig.H}:r={FPS}:d=20", "-pix_fmt", "yuv420p", bundle + "/assets/count.mp4"], check=True)


class Daemon(rig.Daemon):
    def __init__(self, camera, page):
        self.camera, self.page, self.more = camera, page, None
        super().__init__("show")

    def launch(self):
        if self.more is None:
            self.prepare()
        super().launch()

    def prepare(self):
        self.tcp = rig.ports(1)[0]
        vmix.TCP = self.tcp
        add_inputs(self.bundle, self.page)
        # The title has to be there before its feed is.
        plain, self.more = self.args, []
        env = dict(os.environ, HOME=f"{self.dir}/home", FREEMIX_ADMIN_TOKEN=rig.TOKEN, FREEMIX_OPERATOR_TOKEN=rig.OPERATOR)
        self.p = subprocess.Popen([BIN + "/freemixd", "serve", self.bundle, "--sim", "--port", str(self.http), "--control-listen", f"127.0.0.1:{self.control}"],
                                  stdin=subprocess.DEVNULL, stdout=open(self.log, "a"), stderr=subprocess.STDOUT, env=env)
        until("the first daemon", lambda: self.cli("status").returncode == 0, 60)
        now = self.graphics("show.get", {})
        self.graphics("designs.create", {"title": str(TITLE), "name": "Score", "preset": "lower_third", "width": rig.W, "height": rig.H, "project": now["project"],
                                         "log": now["log"], "revision": now["revision"], "retryKey": "vmix-desks"}, "--project", now["project"], "--grant", "edit")
        check(self.stop() == 0, "the first daemon ends")
        os.makedirs(f"{WORK}/feeds")
        os.makedirs(f"{self.dir}/clips")
        with open(f"{WORK}/feeds/scores.csv", "w") as f:
            f.write("home,score\nAna,3\nBo,5\nCy,8\n")
        feeds = f"{WORK}/feeds.json"
        with open(feeds, "w") as f:
            json.dump({"version": 1, "sources": [{"id": "scores", "file": {"root": f"{WORK}/feeds", "path": "scores.csv"}, "format": "csv", "interval_ms": 1000}],
                       "titles": [{"id": "score", "source": "scores", "input": TITLE, "row": 0, "fields": [{"field": 1, "column": "home", "kind": "text"},
                                                                                                        {"field": 2, "column": "score", "kind": "text"}]}]}, f)
        os.chmod(feeds, 0o600)
        self.args = plain + ["--allow-replay", "102", "--vmix-listen", f"127.0.0.1:{self.tcp}", "--vmix-tcp-role", "operator+graphics", "--data-feeds", feeds,
                             "--ptz", f"102=127.0.0.1:{self.camera.port},presets=8", "--live-delay", "101=240+240", "--live-delay-clips", f"{self.dir}/clips/delay.mp4",
                             "--browser-helper", BIN + "/freemix-browser", "--allow-network-input", str(PAGE), "--allow-browser", f"{PAGE}={self.page}",
                             "--browser-options", f"{PAGE}=private"]

    def graphics(self, method, values, *more):
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", f"127.0.0.1:{self.control}", *more],
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=rig.TOKEN))
        check(r.returncode == 0, method, r.stdout[-400:], r.stderr[-400:])
        return json.loads(r.stdout)

    def program(self):
        """The picture that Program shows now, and when it was asked for."""
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/monitor/program", headers={"Authorization": f"Bearer {rig.OPERATOR}"})
        at = time.monotonic()
        with urllib.request.urlopen(ask, timeout=10) as reply:
            body = reply.read()
        at = (at + time.monotonic()) / 2
        raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", "-", "-vf", f"scale={rig.W}:{rig.H}", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], input=body, capture_output=True).stdout
        check(len(raw) == rig.W * rig.H * 3, "the picture of Program", len(raw))
        return raw, at

    def shown(self):
        """(camera, number, moment) of Program, or None between two pictures."""
        raw, at = self.program()
        # The number is painted in grey, so any one of the colours has it, in full range.
        grey = bytes(16 + v * 219 // 255 for v in raw[1::3])
        got = rig.read_picture(grey)
        return (*got, at) if got else None


class Desk:
    def __init__(self, daemon):
        self.d, self.line = daemon, Line()

    def do(self, function, **more):
        words = "&".join(f"{k}={v}" for k, v in more.items())
        self.line.say(f"FUNCTION {function} {words}".rstrip())
        got = self.line.line()
        check(got == DONE, function + " " + words, got, open(self.d.log).read()[-600:])

    def refused(self, function, **more):
        self.line.say(f"FUNCTION {function} " + "&".join(f"{k}={v}" for k, v in more.items()))
        got = self.line.line()
        check(got.startswith(b"FUNCTION ER ") and b"forbidden" not in got, function + " is refused", got)
        return got.decode().strip()

    def state(self):
        self.line.say("XML")
        return ET.fromstring(self.line.take(int(self.line.line().split()[1])))

    def input(self, number):
        return self.state().find(f"inputs/input[@number='{number}']")

    def number(self, name):
        return next(i.get("number") for i in self.state().iter("input") if i.get("title") == name)

    def rate(self, seconds=1.2):
        """How fast Program runs through a camera's pictures, and which it shows."""
        seen, end = [], time.monotonic() + seconds
        while time.monotonic() < end:
            got = self.d.shown()
            if got:
                seen.append(got)
        check(len(seen) >= 4 and len({s[0] for s in seen}) == 1, "Program shows one camera", seen)
        span = seen[-1][2] - seen[0][2]
        return seen[0][0], (seen[-1][1] - seen[0][1]) / span / FPS, seen


def consecutive(path, camera, least, most):
    got = rig.pictures(path)
    check(None not in got and {p[0] for p in got} == {camera} and least <= len(got) <= most, "the pictures of " + os.path.basename(path), len(got), got[:3])
    steps = [b[1] - a[1] for a, b in zip(got, got[1:])]
    # The live input may hold or drop a picture under load; the clip must not add to that.
    check(all(0 <= s <= 3 for s in steps) and sum(s != 1 for s in steps) <= 4, "one picture after the other in " + os.path.basename(path), [s for s in steps if s != 1])
    return got


def replay(d, v):
    events = lambda: d.status()["events"]
    v.do("ReplayMarkIn")
    time.sleep(3)
    v.do("ReplayMarkOut")
    first = until("an event from two marks", events)[0]
    v.do("ReplayMarkInOutLiveFuture", Value=3)
    check(len(events()) == 1, "an event into the future is not there at once")
    until("an event into the future", lambda: len(events()) == 2, 10)
    second = events()[-1]
    spans = [e["out_frame"] - e["in_frame"] for e in (first, second)]
    check(all(75 <= s <= 115 for s in spans), "the length of both events", spans)

    # Program shows deck A from here on.
    a = v.number("Replay A")
    v.do("ReplayACamera1")
    v.do("ActiveInput", Input=a)
    v.do("ReplayPlayLastEvent", Channel="A")
    time.sleep(0.5)
    camera, speed, seen = v.rate()
    check(camera == 101 and 0.85 < speed < 1.15, "an event plays", camera, speed)
    v.do("ReplayFastForward", Channel="A", Value=2)
    v.do("ReplayPause", Channel="A")
    v.do("ReplayPlayBackward", Channel="A")
    time.sleep(0.3)
    back = v.rate(0.8)[1]
    check(-1.2 < back < -0.8, "it plays backward", back)
    v.do("ReplayPause", Channel="A")
    v.do("ReplaySelectLastEvent", Channel="A")
    v.do("ReplayUpdateSelectedSpeedFromValue", Channel="A", Value=0.5)
    v.do("ReplayPlaySelectedEvent", Channel="A")
    time.sleep(0.5)
    slow = v.rate()[1]
    check(0.4 < slow < 0.6, "an event at its own speed", slow)
    v.do("ReplayPause", Channel="A")
    early = until("a picture", d.shown)

    def standing():
        one = d.shown()
        time.sleep(0.3)
        two = d.shown()
        return two if one and two and one[:2] == two[:2] else None
    still = until("a standing picture", standing)
    print(f"   deck A right after the pause {early[1]}, standing {still[1]}", flush=True)
    v.do("ReplaySetChannelBToATimecodeAndCamera")
    v.do("ActiveInput", Input=v.number("Replay B"))
    time.sleep(0.5)
    other = until("the picture of deck B", standing)
    print(f"   deck B {other[1]}", flush=True)
    check(other[0] == still[0] and abs(other[1] - still[1]) <= 1, "deck B stands where deck A does", still, other)

    d.do("replay", "bin", "add", "Best")
    place = d.status()["bins"][0]["id"]
    v.do("ReplayCopyLastEvent", Value=1)
    check([e.get("bins", []) for e in events()] == [[], [place]], "a copy into list 2", events())
    v.do("ReplaySelectEvents2")
    check(v.input(a).find("replay").get("events") == "2", "the list in the document")
    v.do("ReplayMoveLastEvent", Value=0)
    check([e.get("bins", []) for e in events()] == [[], []], "a move out of list 2", events())
    v.do("ReplaySelectEvents1")

    v.do("ReplayExportLastEvent")
    movie = until("the exported event", lambda: glob.glob(d.dir + "/out/vmix-event-*.mp4"), 60)[0]
    until("the export is done", lambda: subprocess.run(["ffprobe", "-v", "error", movie], capture_output=True).returncode == 0, 60)
    time.sleep(1)
    got = consecutive(movie, 101, spans[1], spans[1])

    v.do("ReplayStopRecording")
    check(d.status()["sources"] == [] and v.input(a).find("replay").get("recording") == "False", "replay stops recording")
    v.do("ReplayStartRecording")
    check(sorted(s if isinstance(s, int) else s["value"] for s in d.status()["sources"]) == [101, 102], "replay records again", d.status()["sources"])
    passed(f"replay: two events by marks and into the future ({spans[0]} and {spans[1]} frames); on Program one plays at {speed:.2f}, backward at {back:.2f}, "
           f"at its own half speed at {slow:.2f}; deck B goes to the picture of A; lists, export of all {len(got)} pictures in order, stop and start of recording")


def delay(d, v):
    cam = v.number("Cam 101")
    clips = lambda: sorted(glob.glob(d.dir + "/clips/delay*.mp4"))
    whole = lambda n: len(clips()) == n and subprocess.run(["ffprobe", "-v", "error", clips()[-1]], capture_output=True).returncode == 0
    v.do("SaveVideoDelay", Input=cam, Duration=2000)
    until("the clip of a live delay", lambda: whole(1), 30)
    v.do("VideoDelayStartRecording", Input=cam)
    time.sleep(2)
    v.do("VideoDelayStopRecording", Input=cam)
    until("a recording of a live delay", lambda: whole(2), 30)
    v.do("VideoDelayStartRecording", Input=cam, Duration=1500)
    until("a recording that ends by itself", lambda: whole(3), 30)
    time.sleep(1)
    sizes = [len(consecutive(path, 101, *wanted)) for path, wanted in zip(sorted(clips(), key=os.path.getmtime), ((60, 60), (54, 75), (44, 56)))]
    why = v.refused("SaveVideoDelay", Input=cam, Duration=60000)
    passed(f"live delay: clips of {sizes[0]}, {sizes[1]} and {sizes[2]} pictures in order for 2 s, start and stop, and a Duration of 1.5 s; more than it holds: {why}")


def cameras(d, v):
    who, cam = d.camera, v.number("Cam 102")

    def told(what, wanted, function, **more):
        del who.told[:]
        v.do(function, Input=cam, **more)
        return until(what, lambda: next((b for b in list(who.told) if re.fullmatch(wanted, b, re.S)), None), 5)

    move = told("pan left", rb"\x81\x01\x06\x01(.)(.)\x01\x03\xff", "PTZMoveLeft", Value=1)
    slow = told("pan left slowly", rb"\x81\x01\x06\x01(.)(.)\x01\x03\xff", "PTZMoveLeft", Value=0.2)
    check(move[4] > slow[4] >= 1, "its speed", move, slow)
    told("up and right", rb"\x81\x01\x06\x01..\x02\x01\xff", "PTZMoveUpRight", Value=0.5)
    told("stop", rb"\x81\x01\x06\x01..\x03\x03\xff", "PTZMoveStop")
    told("zoom in", rb"\x81\x01\x04\x07[\x20-\x27]\xff", "PTZZoomIn", Value=1)
    told("zoom stops", rb"\x81\x01\x04\x07\x00\xff", "PTZZoomStop")
    told("focus by hand", rb"\x81\x01\x04\x38\x03\xff", "PTZFocusManual")
    told("focus by itself", rb"\x81\x01\x04\x38\x02\xff", "PTZFocusAuto")
    told("preset 3", rb"\x81\x01\x04\x3f\x02\x03\xff", "PTZMoveToVirtualInputPositionByIndex", Value=3)
    passed("PTZ, at a SIMULATED camera on UDP: pan at two speeds, diagonal, stop, zoom, focus and a preset arrive as VISCA")


def page(d, v):
    number = v.number("Page")
    v.do("ActiveInput", Input=number)

    def colour(what, red, blue):
        def seen():
            raw = d.program()[0]
            r, _, b = raw[(90 * rig.W + 160) * 3:][:3]
            return (r > 180) == red and (b > 180) == blue
        until(what, seen, 40)
    colour("the page is red", True, False)
    v.do("BrowserNavigate", Input=number, Value=d.page.replace("/red", "/blue"))
    colour("the next page is blue", False, True)
    v.do("BrowserBack", Input=number)
    colour("back to red", True, False)
    v.do("BrowserForward", Input=number)
    colour("forward to blue", False, True)
    before = Pages.asked.count("/blue")
    v.do("BrowserReload", Input=number)
    until("the page is asked for again", lambda: Pages.asked.count("/blue") > before)
    passed("web page: Chromium's picture on Program follows navigate, back and forward, and a reload asks the page server again")


def data(d, v):
    title = v.number("Score")
    texts = lambda: [t.text for t in v.input(title).iter("text")][:2]
    until("the first row", lambda: texts() == ["Ana", "3"], 20)
    for function, value, wanted in (("DataSourceNextRow", "scores", ["Bo", "5"]), ("DataSourceSelectRow", "scores,2", ["Cy", "8"]), ("DataSourcePreviousRow", "scores", ["Bo", "5"])):
        v.do(function, Value=value)
        until(function, lambda: texts() == wanted)
    passed("data source: next, select and previous row of a CSV file change the title")


def sound(d, v):
    level = lambda: float(v.input(1).get("volume"))
    v.do("SetVolume", Input=1, Value=100)
    begun = time.monotonic()
    v.do("SetVolumeFade", Input=1, Value="20,1500")
    seen = []
    while time.monotonic() - begun < 2:
        seen.append(level())
        time.sleep(0.05)
    check(seen == sorted(seen, reverse=True) and len(set(seen)) > 10 and seen[0] > seen[len(seen) // 3] > seen[-1], "a fade", seen)
    # `volume` is an amplitude, the fourth power of the fader.
    check(abs(seen[-1] - 0.16) < 0.02, "the end of a fade", seen[-1])
    passed(f"volume fade: {len(set(seen))} levels on the way down in 1.5 s, and it ends at 20")


def movie(d, v):
    number, camera = v.number("Movie"), v.number("Cam 101")
    playing = lambda: v.input(number).get("state") == "Running"
    v.do("ActiveInput", Input=camera)
    v.do("Pause", Input=number)
    until("the movie stands", lambda: not playing())
    for function in ("AutoPlayOn", "AutoPauseOn"):
        v.do(function, Input=number)
    v.do("ActiveInput", Input=number)
    until("it plays on Program", playing)
    v.do("ActiveInput", Input=camera)
    until("it stands off Program", lambda: not playing())
    v.do("AutoPlayOff", Input=number)
    v.do("ActiveInput", Input=number)
    time.sleep(1)
    check(not playing(), "it stands on Program without the rule")
    passed("auto play and auto pause: a movie starts as it comes on Program and stops as it leaves, until it is turned off")


def layers(d, v):
    """The same layer gets another input again and again, and stays the same layer."""
    boxes = v.number("Boxes")
    for name, colour in (("Red", "e00000"), ("Blue", "0000e0")):
        v.do("AddInput", Value="Colour|%23" + colour, Input=name)
    key = {name: v.input(v.number(name)).get("key") for name in ("Red", "Blue", "Cam 101")}
    scene = next(s["scene"] for s in d.graphics("scenes.list", {}, "--grant", "graphics-read")["scenes"] if s["name"] == "Boxes")
    rows = lambda: d.graphics("scenes.layers", {"scene": scene}, "--grant", "graphics-read")["layers"]
    first = rows()
    v.do("ActiveInput", Input=boxes)

    def shows(red, blue):
        raw = d.program()[0]
        r, _, b = raw[(rig.H // 2 * rig.W + rig.W * 3 // 4) * 3:][:3]
        return (r > 180) == red and (b > 180) == blue
    for function, name in (("SetLayer", "Red"), ("SetLayer", "Blue"), ("SetMultiViewOverlay", "Red"), ("SetLayer", "Blue"), ("SetLayer", "Cam 101"), ("SetLayer", "Red")):
        v.do(function, Input=boxes, Value="2," + v.number(name))
        seen = {o.get("index"): o.get("key") for o in v.input(boxes).iter("overlay")}
        check(seen == {"0": key["Cam 101"], "1": key[name]}, function + " in the document", seen, key)
        if name != "Cam 101":
            until("the layer on Program is " + name, lambda: shows(name == "Red", name == "Blue"))
        now = rows()
        check([{k: w for k, w in r.items() if k != "input"} for r in now] == [{k: w for k, w in r.items() if k != "input"} for r in first], "only the source has changed", now)
    why = v.refused("SetLayer", Input=boxes, Value="2," + boxes)
    check(len(rows()) == 2, "a refused input leaves the layer", rows())
    # The numbers of removed inputs are not used again, and nobody has to know.
    v.do("ActiveInput", Input=v.number("Cam 101"))
    for turn in range(2):
        v.do("AddInput", Value="Colour|%23112233", Input="Short lived")
        v.do("RemoveInput", Input=v.number("Short lived"))
    passed(f"layers: one layer took five other inputs in turn over SetLayer and SetMultiViewOverlay, in the document and on Program, with its number and place kept; {why}")


def isos(d, v):
    files = lambda: sorted(p for p in glob.glob(d.dir + "/rec/cam10[12]*.mp4"))
    on = lambda: v.state().findtext("multiCorder") == "True"
    until("the ISO recorders run", on)
    v.do("StopMultiCorder")
    until("they stop", lambda: not on(), 30)
    until("whole files", lambda: all(subprocess.run(["ffprobe", "-v", "error", p], capture_output=True).returncode == 0 for p in files()), 30)
    first = files()
    check(len(first) == 2, "a file for each camera", first)
    v.do("StartMultiCorder")
    until("they run again", on)
    time.sleep(4)
    v.do("StopMultiCorder")
    until("they stop again", lambda: not on(), 30)
    second = until("files of a second take", lambda: [p for p in files() if p not in first] if len(files()) == 4 else None, 20)
    time.sleep(1)
    sizes = [len(consecutive(p, 101 if "cam101" in p else 102, 90, 200)) for p in second]
    passed(f"ISO: MultiCorder stopped and started the recorders of both cameras; the second take has {sizes[0]} and {sizes[1]} pictures in order")


def main():
    web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Pages)
    threading.Thread(target=web.serve_forever, daemon=True).start()
    os.makedirs(f"{WORK}/music")
    mtx, cams, d = rig.server(WORK, rig.CONFIG), [rig.Camera(c) for c in rig.CAMS], None
    try:
        time.sleep(3)
        d = Daemon(Camera(), f"http://127.0.0.1:{web.server_port}/red")
        d.session()
        time.sleep(6)
        v = Desk(d)
        preset = v.state().findtext("preset")
        check(preset == "show.freemix", "the name of the project in the document", preset)
        for part in (data, sound, movie, layers, cameras, delay, replay, page, isos):
            part(d, v)
        v.line.sock.close()
        code = d.stop()
        check(code == 0, "the daemon ends", code, open(d.log).read()[-1500:])
        check(not rig.FAILED, "the rig", rig.FAILED)
    except BaseException:
        if d is not None and os.path.exists(d.log):
            print("--- end of the daemon's log\n" + open(d.log).read()[-2500:])
        raise
    finally:
        if d is not None and d.p.poll() is None:
            d.p.kill()
        for c in cams:
            c.stop()
        mtx.kill()


main()
