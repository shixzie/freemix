"""One run of vmix_desks.sh. What a function did is judged from outside: by the numbers in the pictures that
Program shows and that files hold, by what the camera was sent and by what the page server was asked."""
import glob, http.server, json, os, re, shutil, socket, struct, subprocess, sys, threading, time, urllib.request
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
DECK_A, DECK_B, PAGE, MOVIE, CLIPS, TITLE, BOXES, SLIDES, FIELDS = 201, 202, 30, 40, 41, 50, 60, 70, 80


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


def nibbles(n):
    return bytes(n >> s & 15 for s in (12, 8, 4, 0))


def signed(four):
    n = four[0] << 12 | four[1] << 8 | four[2] << 4 | four[3]
    return n - 0x10000 if n > 0x7fff else n


class Camera:
    """A simulated PTZ camera. It speaks VISCA over IP: eight bytes of header, then one command.
    It says where it stands, and stands where it is sent at once."""

    def __init__(self):
        self.sock, self.told = socket.socket(socket.AF_INET, socket.SOCK_DGRAM), []
        self.pan, self.tilt, self.zoom, self.drift = 0, 0, 0, 0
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
                if body[1:4] == b"\x01\x06\x02":
                    self.pan, self.tilt = signed(body[6:10]), signed(body[10:14])
                elif body[1:4] == b"\x01\x04\x47":
                    self.zoom = signed(body[4:8]) & 0xffff
                for reply in (b"\x90\x41\xff", b"\x90\x51\xff"):
                    self.sock.sendto(struct.pack(">HHI", 0x0111, len(reply), serial) + reply, peer)
            elif kind == 0x0110:
                self.pan += self.drift
                reply = {b"\x06\x12": nibbles(self.pan) + nibbles(self.tilt), b"\x04\x47": nibbles(self.zoom)}.get(body[2:4], b"\x02")
                reply = b"\x90\x50" + reply + b"\xff"
                self.sock.sendto(struct.pack(">HHI", 0x0111, len(reply), serial) + reply, peer)

    def moves(self):
        """The places that it was sent to since `told` was emptied."""
        return [(signed(b[6:10]), signed(b[10:14])) for b in list(self.told) if b[1:4] == b"\x01\x06\x02"]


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
                               (MOVIE, "Movie", {"Media": {"asset_uri": "asset://count.mp4", "playback": {"end_action": "Loop"}}}),
                               (FIELDS, "Fields", {"Media": {"asset_uri": "asset://fields.mp4", "playback": {"end_action": "Loop"}}}),
                               (CLIPS, "Clips", {"Media": {"asset_uri": "asset://count.mp4", "playback": {"end_action": "Loop"}}})):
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
    p.setdefault("media_lists", []).append({"input": {"value": CLIPS}, "list": {"items": [
        {"id": 1, "asset_uri": "asset://count.mp4", "title": "Opener"}, {"id": 2, "asset_uri": "asset://other.mp4"}]}})
    p["replay"].update(sources=[{"value": 101}, {"value": 102}], retention_seconds=120)
    json.dump(whole, open(path, "w"))
    os.makedirs(bundle + "/assets", exist_ok=True)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"testsrc=s={rig.W}x{rig.H}:r={FPS}:d=20", "-pix_fmt", "yuv420p", bundle + "/assets/count.mp4"], check=True)
    shutil.copy(bundle + "/assets/count.mp4", bundle + "/assets/other.mp4")
    # A white box on black that is 30 pixels further on in the odd lines, in every picture alike. The file
    # calls itself progressive, or the server would deinterlace it before any effect.
    box = "if(between(X,if(mod(Y,2),120,90),if(mod(Y,2),199,169)),235,16)"
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=black:s={rig.W}x{rig.H}:r={FPS}:d=4", "-vf", f"format=yuv420p,geq=lum='{box}':cb=128:cr=128",
                    "-crf", "5", "-pix_fmt", "yuv420p", bundle + "/assets/fields.mp4"], check=True)
    os.makedirs(bundle + "/assets/slides")
    for name, colour in (("a", "0xe00000"), ("b", "0x0000e0")):
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color={colour}:s={rig.W}x{rig.H}", "-frames:v", "1", f"{bundle}/assets/slides/{name}.png"], check=True)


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
        os.makedirs(f"{self.dir}/vmix")
        with open(f"{WORK}/feeds/scores.csv", "w") as f:
            f.write("home,score\nAna,3\nBo,5\nCy,8\n")
        feeds = f"{WORK}/feeds.json"
        with open(feeds, "w") as f:
            json.dump({"version": 1, "sources": [{"id": "scores", "file": {"root": f"{WORK}/feeds", "path": "scores.csv"}, "format": "csv", "interval_ms": 1000}],
                       "titles": [{"id": "score", "source": "scores", "input": TITLE, "row": 0, "fields": [{"field": 1, "column": "home", "kind": "text"},
                                                                                                        {"field": 2, "column": "score", "kind": "text"}]}]}, f)
        os.chmod(feeds, 0o600)
        self.args = plain + ["--allow-replay", "102", "--vmix-listen", f"127.0.0.1:{self.tcp}", "--vmix-tcp-role", "operator+graphics", "--vmix-files", f"{self.dir}/vmix", "--data-feeds", feeds,
                             "--ptz", f"102=127.0.0.1:{self.camera.port},presets=8", "--live-delay", "101=240+240", "--live-delay-clips", f"{self.dir}/clips/delay.mp4",
                             "--browser-helper", BIN + "/freemix-browser", "--allow-network-input", str(PAGE), "--allow-browser", f"{PAGE}={self.page}",
                             "--browser-options", f"{PAGE}=private"]

    def graphics(self, method, values, *more):
        r = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", f"127.0.0.1:{self.control}", *more],
                           stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=30, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=rig.TOKEN))
        check(r.returncode == 0, method, r.stdout[-400:], r.stderr[-400:])
        return json.loads(r.stdout)

    def program(self, bus="program"):
        """The picture that Program shows now, and when it was asked for."""
        ask = urllib.request.Request(f"http://127.0.0.1:{self.http}/api/monitor/{bus}", headers={"Authorization": f"Bearer {rig.OPERATOR}"})
        at = time.monotonic()
        with urllib.request.urlopen(ask, timeout=10) as reply:
            body = reply.read()
        at = (at + time.monotonic()) / 2
        raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", "-", "-vf", f"scale={rig.W}:{rig.H}", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], input=body, capture_output=True).stdout
        check(len(raw) == rig.W * rig.H * 3, "the picture of Program", len(raw))
        return raw, at

    def pixel(self, x, y, bus="program"):
        """(red, green, blue) at a place of Program, both from 0 to 1."""
        return tuple(self.program(bus)[0][(int(y * (rig.H - 1)) * rig.W + int(x * (rig.W - 1))) * 3:][:3])

    def told(self):
        """What there is to know when Program has no picture of a camera that can be read."""
        raw = self.program()[0]
        rows = [[raw[(y * rig.W + i * rig.CELL + 8) * 3 + 1] for i in range(rig.CELLS)] for y in (45, 135)]
        inputs = [line for line in self.cli("input", "list").stdout.splitlines() if "am 10" in line]
        return rows, inputs, self.cli("status").stdout[:600], open(self.log).read()[-600:]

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
    def sound_is(expected):
        try:
            with open(f"{d.dir}/store/decks.json") as book:
                decks = json.load(book)["decks"]
        except FileNotFoundError:
            return False
        return all(decks[name]["sound"] == expected for name in ("a", "b"))

    v.refused("ReplaySetAudioSource", Value=3)
    v.do("ReplaySetAudioSource", Value=2)
    until("both decks take sound from camera 2", lambda: sound_is({"Camera": {"id": 102}}))
    v.do("ReplaySetAudioSource", Value="Follow")
    until("each deck follows its own camera", lambda: sound_is("Angle"))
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
    told("home", rb"\x81\x01\x06\x04\xff", "PTZHome")
    told("focus by itself", rb"\x81\x01\x04\x38\x02\xff", "PTZFocusAuto")
    told("preset 3", rb"\x81\x01\x04\x3f\x02\x03\xff", "PTZMoveToVirtualInputPositionByIndex", Value=3)
    passed("PTZ, at a SIMULATED camera on UDP: pan at two speeds, diagonal, stop, zoom, focus and a preset arrive as VISCA")


def positions(d, v):
    """Virtual inputs with a place for their camera. Judged by the bytes that the simulated camera got."""
    who, cam, red = d.camera, v.number("Cam 102"), v.number("Red")
    v.do("ActiveInput", Input=red)
    v.do("PreviewInput", Input=v.number("Blue"))

    def stand(pan, tilt, zoom):
        """Somebody turns it by its own remote. The daemon looks every other second."""
        who.pan, who.tilt, who.zoom = pan, tilt, zoom
        time.sleep(3)

    def quiet(what):
        time.sleep(2)
        check(who.moves() == [], what, who.moves())

    def goes(what, place, lens):
        until(what, lambda: who.moves() == [place] and any(b[1:4] == b"\x01\x04\x47" for b in list(who.told)), 5)
        time.sleep(1.5)
        sent = [b.hex(" ") for b in list(who.told) if b[1:4] in (b"\x01\x06\x02", b"\x01\x04\x47")]
        check(len(sent) == 2 and (who.pan, who.tilt, who.zoom) == (*place, lens), what + ", once", sent, who.pan, who.tilt, who.zoom)
        del who.told[:]
        return sent
    who.drift = 5
    time.sleep(3)
    why = v.refused("PTZCreateVirtualInput", Input=cam)
    who.drift = 0
    stand(300, -70, 900)
    v.do("PTZCreateVirtualInput", Input=cam)
    one = v.number("Cam 102 Position")
    stand(-500, 40, 100)
    v.do("PTZCreateVirtualInput", Input=cam)
    two = v.number("Cam 102 Position 2")
    del who.told[:]
    v.do("PreviewInput", Input=one)
    wire = goes("the first position in Preview", (300, -70), 900)
    check(wire == ["81 01 06 02 " + wire[0][12:17] + " 00 01 02 0c 0f 0f 0b 0a ff", "81 01 04 47 00 03 08 04 ff"], "the bytes", wire)
    # On air the camera stays, however it is on air.
    v.do("ActiveInput", Input=cam)
    v.do("PreviewInput", Input=two)
    quiet("the camera is on Program")
    v.do("ActiveInput", Input=red)
    v.do("PreviewInput", Input=two)
    goes("the second position once the camera is off Program", (-500, 40), 100)
    v.do("Cut")
    v.do("PreviewInput", Input=one)
    v.do("Fade", Duration=1000)
    quiet("a fade from one position of the camera to another")
    # The fade has left the second one in Preview, and it gets the camera now.
    v.do("ActiveInput", Input=red)
    goes("what is still in Preview when the camera leaves Program", (-500, 40), 100)
    v.do("PreviewInput", Input=v.number("Blue"))
    v.do("OverlayInput3In", Input=cam)
    v.do("PreviewInput", Input=one)
    quiet("the camera is on an overlay channel")
    v.do("PreviewInput", Input=v.number("Blue"))
    v.do("OverlayInput3Out")
    quiet("nothing in Preview wants the camera any more")
    stand(1000, 200, 5000)
    v.do("PTZUpdateVirtualInput", Input=one)
    stand(0, 0, 0)
    quiet("an update moves nothing")
    v.do("PTZMoveToVirtualInputPosition", Input=one)
    goes("the new first position by name", (1000, 200), 5000)
    v.do("PTZMoveToVirtualInputPosition", Input=two)
    goes("the second position is as it was", (-500, 40), 100)
    whys = [v.refused(f, Input=n) for f, n in (("PTZUpdateVirtualInput", cam), ("PTZMoveToVirtualInputPosition", cam), ("PTZCreateVirtualInput", red))]
    passed(f"PTZ virtual inputs, at a SIMULATED camera on UDP: two places are kept and gone to as {wire}, once as the input comes to Preview, "
           f"not while the camera is on Program, in a fade or on an overlay, and as soon as it is off; update and move by name; while it moves: {why}; {whys}")


def waiting(d, v):
    """An overlay channel in Preview only. Judged by the pictures of both buses."""
    red, blue, score = v.number("Red"), v.number("Blue"), v.number("Score")
    v.do("AddInput", Value="Colour|%2300a000", Input="Green")
    v.do("CreateVirtualInput", Input=v.number("Green"))
    small = v.number("Green Virtual")
    v.do("SetZoom", Input=small, Value=0.5)
    v.do("ActiveInput", Input=red)
    v.do("PreviewInput", Input=blue)
    paints(d, "red", (0.5, 0.5, RED))
    until("Preview is blue", lambda: like(d.pixel(0.5, 0.5, "preview"), BLUE))
    time.sleep(1)
    air, plain = d.program()[0], d.program("preview")[0]
    row = lambda n: next(o for o in v.state().iter("overlay") if o.get("number") == str(n))
    green = (0, 160, 0)
    for n in range(1, 9):
        v.do(f"PreviewOverlayInput{n}", Input=small)
        until(f"channel {n} in Preview", lambda: like(d.pixel(0.5, 0.5, "preview"), green))
        check(like(d.pixel(0.02, 0.02, "preview"), BLUE), "Preview around it", d.pixel(0.02, 0.02, "preview"))
        check((row(n).get("preview"), row(n).text) == ("True", small), "the document", ET.tostring(row(n)))
        for _ in range(3):
            check(d.program()[0] == air, f"channel {n} is not on Program")
        v.do(f"PreviewOverlayInput{n}", Input=small)
        until(f"channel {n} has left Preview", lambda: d.program("preview")[0] == plain)
        check(row(n).get("preview") != "True" and not row(n).text, "the document after it", ET.tostring(row(n)))
    v.do("PreviewOverlayInput1", Input=score)
    title = until("a title over Preview", lambda: sum(a != b for a, b in zip(d.program("preview")[0], plain)))
    check(d.program()[0] == air, "the title is not on Program")
    v.do("PreviewOverlayInput1", Input=score)
    v.do("PreviewOverlayInput4", Input=small)
    until("channel 4 in Preview", lambda: like(d.pixel(0.5, 0.5, "preview"), green))
    check(d.program()[0] == air, "Program before the take")
    v.do("OverlayInput4In")
    paints(d, "channel 4 taken", (0.5, 0.5, green), (0.02, 0.02, RED))
    check(row(4).get("preview") != "True" and row(4).text == small, "the document on air", ET.tostring(row(4)))
    v.do("OverlayInput4Out")
    until("Program is as it was", lambda: d.program()[0] == air)
    until("Preview is as it was", lambda: d.program("preview")[0] == plain)
    passed(f"overlays in Preview: each of the 8 channels is drawn over Preview and goes again, a title too ({title} values), while Program stays the same to the byte; "
           "OverlayInput4In takes to Program what waits in Preview")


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
    # This fixture has a private address grant and no interaction grant.
    # A live device switch can never turn that into permission to type.
    for device in ("Keyboard", "Mouse"):
        for state in ("Disabled", "Enabled"):
            v.refused("Browser" + device + state, Input=number)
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

    def settled(wanted):
        rows = d.graphics("data.mappings", {}, "--grant", "graphics-read")["mappings"]
        row = next(r for r in rows if r["mapping"] == "score")
        return row["state"] == wanted and not row["detail"]["waiting"]

    until("the first row", lambda: texts() == ["Ana", "3"], 20)
    for function, value, wanted in (("DataSourceNextRow", "scores", ["Bo", "5"]), ("DataSourceSelectRow", "scores,2", ["Cy", "8"]), ("DataSourcePreviousRow", "scores", ["Bo", "5"])):
        v.do(function, Value=value)
        until(function, lambda: texts() == wanted)
    passed("data source: next, select and previous row of a CSV file change the title")
    until("ready for automatic movement", lambda: settled("current"))
    v.do("DataSourceAutoNextOn", Value="scores")
    v.do("DataSourcePause", Value="score,Table")
    until("held", lambda: settled("held"))
    with open(f"{WORK}/feeds/scores.csv", "w") as f:
        f.write("home,score\nAna,3\nBo,6\nCy,8\n")
    # One complete listener dwell and several source polls.
    time.sleep(5.4)
    check(texts() == ["Bo", "5"], "a paused title changed", texts())
    v.do("DataSourcePlay", Value="scores")
    until("the held row picks up its new score", lambda: texts() == ["Bo", "6"])
    until("the next dwell advances exactly one row", lambda: texts() == ["Cy", "8"])
    v.do("DataSourceAutoNextOff", Value="score")
    until("ready after automatic movement", lambda: settled("current"))
    v.do("DataSourcePlayPause", Value="scores")
    until("held by toggle", lambda: settled("held"))
    v.do("DataSourcePlayPause", Value="scores")
    until("released by toggle", lambda: settled("current"))
    v.do("DataSourceSelectRow", Value="scores,0")
    until("back on the first row", lambda: texts() == ["Ana", "3"] and settled("current"))
    v.do("DataSourceAutoNextOnOff", Value="score")
    v.do("DataSourceAutoNextOnOff", Value="scores")
    time.sleep(5.4)
    check(texts() == ["Ana", "3"], "auto next kept running after cancellation", texts())
    passed("data holds survive updated cells, resume and release the five-second automatic advance")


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


RED, BLUE, BLACK = (224, 0, 0), (0, 0, 224), (0, 0, 0)


def like(pixel, wanted):
    return all(abs(a - b) <= 24 for a, b in zip(pixel, wanted))


def paints(d, what, *points):
    """Program has these colours at these places."""
    until(what + str(points), lambda: all(like(d.pixel(x, y), wanted) for x, y, wanted in points))


def looks(d, v):
    red = v.number("Red")
    why = v.refused("SetZoom", Input=red, Value=0.5)
    v.do("CreateVirtualInput", Input=red)
    own = v.number("Red Virtual")
    v.do("ActiveInput", Input=own)
    middle, corner, left, right = (0.5, 0.5), (0.05, 0.05), (0.2, 0.5), (0.8, 0.5)
    paints(d, "a virtual input", (*middle, RED), (*corner, RED))
    v.do("SetZoom", Input=own, Value=0.5)
    paints(d, "SetZoom", (*middle, RED), (*corner, BLACK))
    v.do("SetZoom", Input=own, Value=1)
    v.do("SetPanX", Input=own, Value=1)
    paints(d, "SetPanX", (*left, BLACK), (*right, RED))
    v.do("SetPanX", Input=own, Value=0)
    v.do("SetPanY", Input=own, Value=1)
    up, down = d.pixel(0.5, 0.1), d.pixel(0.5, 0.9)
    check(sorted((up, down)) != [up, up] and like(min(up, down), BLACK) and like(max(up, down), RED), "SetPanY", up, down)
    v.do("SetPanY", Input=own, Value=0)
    for function, value, black, stays in (("SetCropX1", 0.5, left, right), ("SetCropX2", 0.5, right, left), ("SetCropY1", 0.5, (0.5, 0.1), (0.5, 0.9)), ("SetCropY2", 0.5, (0.5, 0.9), (0.5, 0.1))):
        v.do(function, Input=own, Value=value)
        paints(d, function, (*black, BLACK), (*stays, RED))
        v.do("SetCrop", Input=own, Value="0,0,1,1")
        paints(d, "SetCrop", (*black, RED), (*stays, RED))
    v.do("SetAlpha", Input=own, Value=0)
    paints(d, "SetAlpha", (*middle, BLACK))
    v.do("SetAlpha", Input=own, Value=128)
    half = until("SetAlpha at half", lambda: 90 < d.pixel(*middle)[0] < 135 and d.pixel(*middle))
    v.do("SetAlpha", Input=own, Value=255)
    # The input that it shows is as it was.
    v.do("ActiveInput", Input=red)
    paints(d, "the first input", (*middle, RED), (*corner, RED))
    v.do("SetCCHue", Input=red, Value=0.6)
    turned = until("SetCCHue", lambda: not like(d.pixel(*middle), RED) and d.pixel(*middle))
    v.do("SetCCHue", Input=red, Value=0)
    paints(d, "no SetCCHue", (*middle, RED))
    passed(f"virtual input: zoom, pan, each crop and alpha ({half}) change its picture on Program and not that of its source; hue turns red into {turned}; elsewhere: {why}")


def effects(d, v):
    boxes = v.number("Boxes")
    v.do("SetLayer", Input=boxes, Value="2," + v.number("Red"))
    v.do("CreateVirtualInput", Input=boxes)
    own = v.number("Boxes Virtual")
    v.do("ActiveInput", Input=own)
    is_red = lambda x: like(d.pixel(x, 0.5), RED)
    straight = lambda: is_red(0.75) and not is_red(0.25)
    mirrored = lambda: is_red(0.25) and not is_red(0.75)
    until("the layer on the right", straight)
    for function, wanted in (("MirrorOn", mirrored), ("Effect1Off", straight), ("Effect1On", mirrored), ("Effect1", straight), ("Effect1", mirrored), ("MirrorOff", straight)):
        v.do(function, Input=own)
        until(function, wanted)
    film = v.number("Movie")
    v.do("Pause", Input=film)
    v.do("CreateVirtualInput", Input=film)
    own = v.number("Movie Virtual")
    v.do("ActiveInput", Input=own)
    time.sleep(1)
    plain = d.program()[0]
    check(d.program()[0] == plain, "a standing picture")
    away = lambda: sum(abs(a - b) for a, b in zip(d.program()[0], plain)) / len(plain)
    v.do("SharpenOn", Input=own)
    sharp = until("SharpenOn", away)
    v.do("SharpenOff", Input=own)
    until("SharpenOff", lambda: away() == 0)
    v.do("SharpenOn", Input=own)
    v.do("SetEffect1Strength", Input=own, Value=1)
    strong = until("SetEffect1Strength 1", lambda: away() > sharp * 1.3 and away())
    v.do("SetEffect1Strength", Input=own, Value=0.1)
    weak = until("SetEffect1Strength 0.1", lambda: 0 < away() < sharp / 2 and away())
    v.do("SetEffect1Strength", Input=own, Value=0)
    until("SetEffect1Strength 0", lambda: away() == 0)
    passed(f"effects: mirror and Effect1 turn the picture round and back; sharpen ({weak:.2f}, {sharp:.2f} and {strong:.2f} by strength) changes the picture and leaves it exactly as it was")


def deinterlace(d, v):
    film = v.number("Fields")
    v.do("Pause", Input=film)
    v.do("CreateVirtualInput", Input=film)
    own = v.number("Fields Virtual")
    v.do("ActiveInput", Input=own)

    white, black = lambda lines: min(lines) > 200, lambda lines: max(lines) < 55

    def shows(first, last):
        """Whether the odd lines have these colours where only the even ones have the box, and where only they have it.
        The even lines always show their own field, and what both fields agree on stays."""
        raw = d.program()[0]
        lines = lambda x, odd: [raw[(y * rig.W + x) * 3 + 1] for y in range(80 + odd, 100, 2)]
        return (all(white(lines(x, 0)) and first(lines(x, 1)) for x in (100, 105, 115)) and all(black(lines(x, 0)) and last(lines(x, 1)) for x in (175, 185, 195))
                and all(white(lines(145, odd)) and black(lines(20, odd)) and black(lines(300, odd)) for odd in (0, 1)))

    combed, whole = lambda: shows(black, white), lambda: shows(white, black)
    until("a picture with two fields", combed)
    plain = d.program()[0]
    for _ in range(2):
        v.do("DeinterlaceOn", Input=own)
        until("DeinterlaceOn", whole)
        v.do("DeinterlaceOff", Input=own)
        until("DeinterlaceOff", lambda: combed() and d.program()[0] == plain)
    passed("deinterlace: a box that is 30 pixels further on in every other line stands in one place on all lines, and comes back exactly as it was")


def mixing(d, v):
    red, blue = v.number("Red"), v.number("Blue")
    v.do("ActiveInput", Input=red)
    v.do("PreviewInput", Input=blue)
    paints(d, "red", (0.5, 0.5, RED))
    v.do("SetFader", Value=128)
    until("SetFader 128", lambda: all(80 < d.pixel(0.5, 0.5)[c] < 145 for c in (0, 2)))
    v.do("SetFader", Value=0)
    paints(d, "SetFader 0", (0.5, 0.5, RED))
    for value in (64, 192, 255):
        v.do("SetFader", Value=value)
    paints(d, "SetFader 255", (0.5, 0.5, BLUE))
    check((v.state().findtext("active"), v.state().findtext("preview")) == (blue, red), "both buses after the fader")
    v.do("SetFader", Value=128)
    until("the way back at half", lambda: all(80 < d.pixel(0.5, 0.5)[c] < 145 for c in (0, 2)))
    # The memory lasts ten seconds, and the wait for the picture may have taken them on a busy machine.
    v.do("SetFader", Value=128)
    check(d.do("mix", "tbar-commit", 1).returncode == 0, "somebody else finishes it")
    paints(d, "somebody else's Finish", (0.5, 0.5, RED))
    for value in (160, 200, 254, 255, 255):
        v.do("SetFader", Value=value)
        time.sleep(0.1)
        check(like(d.pixel(0.5, 0.5), RED), "the rest of the pull changes nothing", value)
    check((v.state().findtext("active"), v.state().findtext("preview")) == (red, blue), "both buses after somebody else's Finish")
    with open(d.log) as f:
        check(f.read().count("T-bar values are ignored") == 1, "the log says it once")
    camera = v.number("Cam 101")
    v.do("ActiveInput", Input=camera)
    time.sleep(0.5)

    def behind(seconds=1.0):
        """How many frames Program is behind the clock that the camera shows."""
        out, end = [], time.monotonic() + seconds
        while time.monotonic() < end:
            got = d.shown()
            if got:
                out.append(got[2] * FPS - got[1])
        check(out, "the camera on Program", *(d.told() if not out else ()))
        return sorted(out)[len(out) // 2]
    before = behind()
    v.do("SetFrameDelay", Input=camera, Value=20)
    time.sleep(1.5)
    late = behind() - before
    v.do("SetFrameDelay", Input=camera, Value=0)
    time.sleep(1)
    check(15 < late < 25 and abs(behind() - before) < 6, "SetFrameDelay", late, behind() - before)
    v.do("PauseRender", Input=camera)
    time.sleep(0.5)
    first = until("a held picture", d.shown)[1]
    time.sleep(1)
    check(d.shown()[1] == first, "PauseRender holds the picture", first)
    v.do("ResumeRender", Input=camera)
    end = time.monotonic() + 15
    while (d.shown() or (0, 0))[1] <= first + 20:
        check(time.monotonic() < end, "ResumeRender", first, d.shown(), *d.told())
    v.do("LivePlayPause", Input=camera)
    time.sleep(0.5)
    first = until("a held picture", d.shown)[1]
    time.sleep(0.7)
    check(d.shown()[1] == first, "LivePlayPause holds the picture", first)
    v.do("LivePlayPause", Input=camera)
    until("LivePlayPause", lambda: (d.shown() or (0, 0))[1] > first + 20)
    passed(f"mixing: the T-bar mixes, goes back and takes; a delay of 20 frames is {late:.0f} in the pictures; a held camera stands and goes on")


def slides(d, v):
    check(d.cli("input", "add", str(SLIDES), "Slides", "slideshow:asset://slides").returncode == 0, "a slideshow", d.last.stderr)
    number = v.number("Slides")
    v.do("ActiveInput", Input=number)
    until("a slide", lambda: any(like(d.pixel(0.5, 0.5), c) for c in (RED, BLUE)), 20)

    def turns(seconds):
        seen, mixed, end = [], 0, time.monotonic() + seconds
        while time.monotonic() < end:
            now = d.pixel(0.5, 0.5)
            colour = "red" if like(now, RED) else "blue" if like(now, BLUE) else None
            mixed += colour is None
            if colour and (not seen or seen[-1] != colour):
                seen.append(colour)
        return len(seen) - 1, mixed
    v.do("SetPictureEffect", Input=number, Value="Cut")
    v.do("SetPictureTransition", Input=number, Value=1)
    time.sleep(1.5)
    quick = turns(6)
    check(4 <= quick[0] <= 7 and quick[1] == 0, "a slide each second, cut", quick)
    v.do("SetPictureEffect", Input=number, Value="Fade")
    v.do("SetPictureEffectDuration", Input=number, Value=1000)
    v.do("SetPictureTransition", Input=number, Value=2)
    time.sleep(2)
    slow = turns(6)
    check(1 <= slow[0] <= 4 and slow[1] >= 5, "a slide with a fade", slow)
    passed(f"slideshow: {quick[0]} cuts in 6 s at 1 s for each slide; then {slow[0]} changes with {slow[1]} mixed pictures at 2 s and a fade of 1 s")


def titles(d, v):
    number = v.number("Score")
    texts = lambda: [t.text for t in v.input(number).iter("text")][:2]
    # data() has given Bo another score by now.
    for function, value, wanted in (("SelectTitlePreset", 2, ["Cy", "8"]), ("PreviousTitlePreset", None, ["Bo", "6"]), ("NextTitlePreset", None, ["Cy", "8"])):
        v.do(function, Input=number, **({} if value is None else {"Value": value}))
        until(function, lambda: texts() == wanted)
    v.do("ActiveInput", Input=number)
    time.sleep(1.5)
    whole = d.program()[0]
    away = lambda: sum(a != b for a, b in zip(d.program()[0], whole))
    for off, on in (("SetTextVisibleOff", "SetTextVisibleOn"), ("SetTextVisible", "SetTextVisible")):
        v.do(off, Input=number, SelectedIndex=0)
        gone = until(off, away)
        v.do(on, Input=number, SelectedIndex=0)
        until(on, lambda: away() == 0)
    greens = lambda: sum(g > 200 and r < 60 and b < 60 for r, g, b in zip(*(d.program()[0][c::3] for c in range(3))))
    check(greens() == 0, "no green yet")
    v.do("SetTextColour", Input=number, SelectedIndex=0, Value="%2300FF00")
    painted = until("SetTextColour", greens)
    time.sleep(1)
    whole = d.program()[0]
    check(away() == 0, "the title stands")
    v.do("TitleBeginAnimation", Input=number, Value="TransitionIn")
    moved = until("TitleBeginAnimation", away, 3)
    until("the animation is over", lambda: away() == 0, 10)
    passed(f"titles: prepared texts by number, back and next; a text goes ({gone} values of the picture) and comes back; its color ({painted} green pixels); "
           f"the way in plays again ({moved} values) and ends where it was")


def gains(d, v):
    camera = v.number("Cam 101")
    v.do("SetVolume", Input=camera, Value=100)
    others = [i.get("number") for i in v.state().iter("input") if i.get("muted") == "False" and i.get("number") != camera]
    for number in others:
        v.do("AudioOff", Input=number)
    v.do("AudioOn", Input=camera)
    v.do("ActiveInput", Input=camera)

    def meters():
        """Both sides of Master, because an input's own meter has one value for both."""
        rows = []
        for _ in range(8):
            row = v.state().find("audio/master")
            rows.append((float(row.get("meterF1")), float(row.get("meterF2"))))
            time.sleep(0.05)
        return tuple(sorted(r[c] for r in rows)[len(rows) // 2] for c in (0, 1))
    until("sound of the camera", lambda: meters()[0] > 0.05)
    plain = meters()
    seen = {}
    for function, value, wanted in (("SetGain", 6, (2, 2)), ("SetGainChannel1", 0, (1, 2)), ("SetGainChannel2", 0, (1, 1)), ("SetGainChannel1", 6, (2, 1)), ("SetGain", 0, (1, 1))):
        v.do(function, Input=camera, Value=value)
        end = time.monotonic() + 10
        while not all(abs(m / p - w) < 0.15 for m, p, w in zip(meters(), plain, wanted)):
            check(time.monotonic() < end, f"{function} {value}", plain, meters(), wanted, [r for r in d.cli("mixer").stdout.splitlines() if "Cam 101" in r])
        seen[function + str(value)] = [round(m / p, 2) for m, p in zip(meters(), plain)]
    total = lambda: float(v.state().find("audio/master").get("meterF1"))
    before = until("sound on Master", lambda: total() > 0.05 and total())
    v.do("SetVolumeBusMixerM", Input=camera, Value=0)
    until("no level to Master", lambda: total() < before / 4)
    v.do("SetVolumeBusMixerM", Input=camera, Value=100)
    until("full level to Master", lambda: total() > before * 0.8)
    for number in others:
        v.do("AudioOn", Input=number)
    listens = lambda: d.cli("monitor", "show").stdout.partition("\n")[2]
    # Without a choice of its own the desk says how it was launched; a solo bus gives way to Program.
    v.do("BusXSoloOn", Value="B")
    v.do("BusXSoloOff", Value="B")
    first = listens()
    check("source=program" in first, "the headphones hear Program", first)
    said = []
    for on, off, more in (("SoloPFLOff", "SoloPFLOn", {}), ("BusXSoloOn", "BusXSoloOff", {"Value": "B"})):
        v.do(on, Input=camera, **more)
        said.append(until(on, lambda: listens() != first and listens()))
        v.do(off, Input=camera, **more)
        until(off + repr((first, listens())), lambda: listens() == first)
    v.do("SetHeadphonesVolume", Value=50)
    until("SetHeadphonesVolume", lambda: listens() != first)
    v.do("SetHeadphonesVolume", Value=100)
    passed(f"sound: gain on both sides or one, as {seen} of the meter; the level to Master alone; the headphone desk follows PFL, bus solo and volume (no device plays them here)")


def files(d, v):
    folder = d.dir + "/vmix"
    red, blue = v.number("Red"), v.number("Blue")
    v.do("ActiveInput", Input=red)
    paints(d, "red", (0.5, 0.5, RED))

    def png(name):
        path = f"{folder}/{name}"
        until(name, lambda: os.path.exists(path))
        got = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_name,width,height", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
        raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True).stdout
        check(got == f"png,{rig.W},{rig.H}", "the size of " + name, got)
        return tuple(raw[(rig.H // 2 * rig.W + rig.W // 2) * 3:][:3])
    v.do("Snapshot", Value="still")
    check(like(png("still.png"), RED), "Snapshot", png("still.png"))
    v.do("SnapshotInput", Input=blue, Value="still.png")
    check(like(png("still-2.png"), BLUE) and like(png("still.png"), RED), "SnapshotInput, and nothing is written over")
    v.do("ListExport", Input=v.number("Clips"), Value="clips")
    until("the list", lambda: os.path.exists(folder + "/clips.m3u"))
    text = open(folder + "/clips.m3u").read()
    check(text.startswith("#EXTM3U") and "count.mp4" in text and "other.mp4" in text and "Opener" in text, "the list", text)
    whys = {v.refused("Snapshot", Value=name) for name in ("../out", "/tmp/out", "a%5Cb", ".hidden")}
    v.refused("Snapshot", Value="still.jpg")
    v.refused("ListExport", Input=red, Value="none")
    v.refused("WriteDurationToRecordingLog", Value="now")
    check(sorted(os.listdir(folder)) == ["clips.m3u", "still-2.png", "still.png"], "only these files", os.listdir(folder))
    passed(f"files: stills of Program and of another input as PNG in full size, a list as M3U, nothing written over or elsewhere: {sorted(whys)}")


def go(d, v):
    red, blue = v.number("Red"), v.number("Blue")
    why = v.refused("GO", Input=red)
    check(d.cli("shortcut", "add", "900", "GO Red", "do", "take:preview").returncode == 0, "a shortcut", d.last.stderr)
    v.do("ActiveInput", Input=red)
    v.do("PreviewInput", Input=blue)
    v.do("GO", Input=red)
    until("GO", lambda: v.state().findtext("active") == blue)
    passed(f"GO: the shortcut of the input runs; without one: {why}")


def angles(d, v):
    """Cameras of an event, its points and its order. Judged by the numbers on Program."""
    events, a = lambda: d.status()["events"], v.number("Replay A")
    # Replay has only just begun to record again.
    time.sleep(3)
    v.do("ReplayMarkIn")
    time.sleep(2)
    count = len(events())
    v.do("ReplayMarkOut")
    until("a third event", lambda: len(events()) == count + 1)
    v.do("ActiveInput", Input=a)
    v.do("ReplayLastEventCameraOn", Value=1)
    v.do("ReplayLastEventCameraOn", Value=2)

    def cameras_seen():
        v.do("ReplayPlayLastEvent", Channel="A")
        seen, end = [], time.monotonic() + 6
        while time.monotonic() < end:
            got = d.shown()
            if got and seen and seen[-1][0] == got[0]:
                # The last one of each camera counts: the first may still be of the deck's event before.
                seen[-1] = got
            elif got:
                seen.append(got)
        return seen
    both = cameras_seen()
    check([s[0] for s in both][-2:] == [101, 102] and abs(both[-1][1] - both[-2][1]) < 25, "both cameras play the event after each other", both, d.status()["players"], events()[-1])
    v.do("ReplayToggleLastEventCamera2")
    v.do("ReplaySetLastEventTextCamera", Value="2,Wide")
    v.do("ReplayAppendLastEventTextCamera", Value="2, shot")
    until("both texts", lambda: events()[-1]["angle_texts"][0]["text"] == "Wide shot")
    last = events()[-1]
    check(not last.get("more_angles") and [t["text"] for t in last["angle_texts"]] == ["Wide shot"], "cameras and texts", last)
    v.do("ReplayDuplicateLastEvent")
    until("a copy", lambda: len(events()) == count + 2)
    copy = events()[-1]
    check((copy["in_frame"], copy["out_frame"]) == (last["in_frame"], last["out_frame"]) and copy["id"] != last["id"], "the copy", copy, last)
    v.do("ReplaySelectLastEvent", Channel="A")

    def first_picture():
        v.do("ReplayJumpToSelectedInPoint", Channel="A")
        time.sleep(0.7)
        return until("the first picture", d.shown)[1]
    was = first_picture()
    v.do("ReplayMoveSelectedInPoint", Channel="A", Value=20)
    moved = first_picture() - was
    check(abs(moved - 20) <= 3, "ReplayMoveSelectedInPoint", moved)
    v.do("ReplayJumpFrames", Channel="A", Value=10)
    time.sleep(0.5)
    v.do("ReplayUpdateSelectedInPoint", Channel="A")
    updated = first_picture() - was
    # The exact frame is judged below. A camera's own number may be off by a late picture or two.
    check(abs(updated - 30) <= 3, "ReplayUpdateSelectedInPoint", updated)
    v.do("ReplayMoveSelectedOutPoint", Channel="A", Value=-10)
    now = events()[-1]
    check((now["in_frame"], now["out_frame"]) == (last["in_frame"] + 30, last["out_frame"] - 10), "both points", now, last)
    check((events()[-2]["in_frame"], events()[-2]["out_frame"]) == (last["in_frame"], last["out_frame"]), "the first one is as it was")
    v.do("ReplayMoveSelectedEventUp", Channel="A")
    v.do("ReplaySelectNextEvent", Channel="A")
    v.do("ReplayPlaySelectedEvent", Channel="A")
    check(d.status()["players"][0]["event"] == last["id"], "the order after moving an event up", d.status()["players"][0]["event"], last["id"])
    v.do("ReplayPause", Channel="A")
    at = d.status()["players"][0]["frame"]
    total = len(events())
    v.do("ReplayMarkInOutRecorded", Channel="A", Value=1)
    until("an event behind the deck", lambda: len(events()) == total + 1)
    new = events()[-1]
    check(new["out_frame"] - new["in_frame"] == FPS and abs(new["out_frame"] - at) <= 1, "ReplayMarkInOutRecorded", new, at)
    passed(f"replay events: two cameras play one after the other, one is taken off again; texts of a camera; a copy whose first picture moves by {moved} and then to {updated} frames "
           f"while the first event stays; a new order; the last second before the deck becomes an event")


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
        for part in (data, sound, movie, layers, looks, effects, deinterlace, mixing, slides, titles, gains, files, go, waiting, cameras, positions, delay, replay, angles, page, isos):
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
