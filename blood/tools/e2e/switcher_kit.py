"""What the scripts of the switcher (surface_parity.py, overlay_outputs.py) share: a small show of numbered movies, the
daemon that plays it, and every door to its switcher. Nothing here judges a picture."""
import base64, copy, http.client, itertools, json, os, re, secrets, signal, socket, struct, subprocess, sys, time, traceback, urllib.parse, zlib
import xml.etree.ElementTree as ET

sys.path.insert(0, "tools/e2e")
from hostile_wire import Control, version
from schedule_media import CELL, H, W, checksum, picture

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
KEYS = {role: secrets.token_hex(32) for role in ("operator", "viewer", "admin")}
FAILED, STARTED, DOUBTS = [], [], []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail)[:900] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def note(text):
    print("  " + text, flush=True)


def judged(name, wrong, off, counted, detail=""):
    """A check on a recording, in which two kinds of fault are told apart. `wrong` is what a slow computer never explains: a foreign
    input or card, a wrong tally, a wrong order, a transition of another kind. `off` pictures are there twice or not at all. If the
    daemon itself counts at least as many for this recording (`counted`), nothing is known about the show: the script goes on, and
    ends with 75 if nothing else fails. Without such a count they are a fault like any other."""
    if wrong or not off or not counted:
        return check(name, not wrong and not off, "%s%s" % (detail, "; %d pictures twice or missing, which the daemon does not count" % off if off and not counted else ""))
    DOUBTS.append("%s: %d pictures twice or missing, and the daemon counts as many" % (name, off))
    print("NOT JUDGED " + DOUBTS[-1], flush=True)
    return False


class Stop(Exception):
    """Nothing after this can be judged."""


def must(name, good, detail=""):
    if not good:
        check(name, False, detail)
        raise Stop(name)


def end_all():
    """Ends every program that this script started, whatever happened."""
    for p in STARTED:
        if p.poll() is None:
            p.kill()
            p.wait()


def run(name, main):
    """The frame of a script: main, the end of every program, and the last line."""
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        main()
    except Stop:
        pass
    except Exception as why:
        check("%s: %s" % (type(why).__name__, why), False, traceback.format_exc()[-900:])
    finally:
        end_all()
    if DOUBTS and not FAILED:
        print("NO VERDICT: the machine was too busy to judge: " + "; ".join(DOUBTS), flush=True)
        sys.exit(75)
    print("FAIL %d check(s) of %s: %s" % (len(FAILED), name, "; ".join(FAILED)) if FAILED else "PASS " + name, flush=True)
    sys.exit(bool(FAILED))


def ports(count):
    """Free a moment ago, for TCP and UDP, below the range of outgoing connections."""
    held, out = [], []
    while len(out) < count:
        port = 20000 + secrets.randbelow(12000)
        tcp, udp = socket.socket(), socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        held += [tcp, udp]
        try:
            tcp.bind(("127.0.0.1", port))
            udp.bind(("127.0.0.1", port))
            out.append(port)
        except OSError:
            pass
    for s in held:
        s.close()
    return out


def movie(path, mark, frames, fps, tone=0):
    """`frames` numbered pictures. With a tone (Hz), a steady sine at an eighth of full scale."""
    sound = ["-f", "lavfi", "-i", "sine=frequency=%d:sample_rate=48000:duration=%f" % (tone, frames / fps)] if tone else []
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(fps), "-i", "-", *sound,
                          "-c:v", "libx264", "-preset", "ultrafast", "-crf", "10", "-g", "12", "-pix_fmt", "yuv420p", *(["-c:a", "aac", "-b:a", "96k", "-ac", "2"] if tone else []), path], stdin=subprocess.PIPE)
    STARTED.append(p)
    for n in range(frames):
        p.stdin.write(picture(mark, n))
    p.stdin.close()
    must("FFmpeg makes " + path, p.wait() == 0)


def png(path, width, height, pixel):
    """A picture of (red, green, blue, alpha) from pixel(x, y)."""
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + b"".join(bytes(pixel(x, y)) for x in range(width)) for y in range(height))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


def luma(path):
    """The brightness of every recorded picture, as the encoder got it: W times H bytes each."""
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "extractplanes=y", "-fps_mode", "passthrough", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    STARTED.append(p)
    count = 0
    while len(raw := p.stdout.read(W * H)) == W * H:
        count += 1
        yield raw
    must("FFmpeg reads " + os.path.basename(path), p.wait() == 0 and count and not raw)


def code(raw, left=0, top=0, half=1):
    """(mark, number) in the band of a numbered picture, or None. With half=2 the picture is drawn at half its size."""
    cell = CELL // half
    row = raw[(top + 10 // half) * W + left:][:W // half]
    cells = [sum(row[i * cell + 3 // half:i * cell + 7 // half]) * half / 4 for i in range(32)]
    value = int("".join("1" if c > 128 else "0" for c in cells), 2)
    mark, number = value >> 24, value >> 12 & 0xfff
    return (mark, number) if value & 0xfff == checksum(mark, number) and all(c < 60 or c > 190 for c in cells) else None


def qoi(data, width, height):
    """The pixels of a QOI picture, three bytes each. https://qoiformat.org/qoi-specification.pdf"""
    must("a wall is a QOI picture of the size that was asked for", data[:12] == b"qoif" + struct.pack(">II", width, height), data[:14])
    out, seen, r, g, b, a, at, room = bytearray(), [(0, 0, 0, 0)] * 64, 0, 0, 0, 255, 14, width * height * 3
    while len(out) < room:
        tag, times = data[at], 1
        at += 1
        if tag >= 0xfe:
            r, g, b = data[at:at + 3]
            at += 3
            if tag == 0xff:
                a = data[at]
                at += 1
        elif tag < 0x40:
            r, g, b, a = seen[tag]
        elif tag < 0x80:
            r, g, b = r + (tag >> 4 & 3) - 2 & 255, g + (tag >> 2 & 3) - 2 & 255, b + (tag & 3) - 2 & 255
        elif tag < 0xc0:
            green = (tag & 63) - 32
            r, g, b = r + green + (data[at] >> 4) - 8 & 255, g + green & 255, b + green + (data[at] & 15) - 8 & 255
            at += 1
        else:
            times = (tag & 63) + 1
        seen[(r * 3 + g * 5 + b * 7 + a * 11) % 64] = (r, g, b, a)
        out += bytes((r, g, b)) * times
    must("a wall ends where a QOI picture ends", len(out) == room and data[at:] == b"\0" * 7 + b"\1", (len(out), data[at:][:20]))
    return bytes(out)


def new_show(name, fps, movies, program, preview, edit=None):
    """A bundle whose inputs are `movies`: rows of (id, name, mark, frames, tone). `edit` may change the project."""
    bundle = "%s/%s.freemix" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p, rate = whole["project"], {"num": fps, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    p["inputs"], p["input_audio_strips"] = [], []
    for number, title, mark, frames, tone in movies:
        movie("%s/assets/m%d.mp4" % (bundle, number), mark, frames, fps, tone)
        one, sound = copy.deepcopy(row), copy.deepcopy(strip)
        one.update(id={"value": number}, name=title, kind={"Media": {"asset_uri": "asset://m%d.mp4" % number}})
        sound["input"] = {"value": number}
        p["inputs"].append(one)
        p["input_audio_strips"].append(sound)
    p["main_mix"] = {"desired_program": {"value": program}, "desired_preview": {"value": preview}}
    for output in p["outputs"]:
        output["video_source"] = output["audio_source"] = {"value": program}
    if edit:
        edit(p)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Refused(Exception):
    pass


class Unknown(Exception):
    """The daemon took the order and could not say in time what became of it."""


class Daemon:
    """The real daemon. `again` counts the orders that had to be asked for twice, by door."""

    def __init__(self, bundle, *more, env={}):
        self.bundle, self.log = bundle, "%s/daemon%d.log" % (WORK, len(STARTED))
        self.port, self.control, self.vmix, self.osc = ports(4)
        self.serial, self.again, self.project, self.late, self.lost, self.starved = itertools.count(1), {}, None, {}, {}, {}
        keys = {"FREEMIX_%s_TOKEN" % role.upper(): key for role, key in KEYS.items()}
        clean = {k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}
        os.makedirs(WORK + "/home", exist_ok=True)
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(self.port), "--control-listen", "127.0.0.1:%d" % self.control,
                                       "--vmix-listen", "127.0.0.1:%d" % self.vmix, "--osc-listen", "127.0.0.1:%d" % self.osc, *more],
                                      stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=dict(clean, HOME=WORK + "/home", **keys, **env))
        STARTED.append(self.p)
        self.line = None
        end = time.monotonic() + 90
        while True:
            try:
                if self.http("GET", "/api/status", key="viewer")[0] == 200:
                    break
            except OSError:
                pass
            must("the daemon starts", self.p.poll() is None and time.monotonic() < end, self.tail())
            time.sleep(0.05)
        self.project = self.agent("show.get")["project"]

    def tail(self, count=2500):
        with open(self.log, errors="replace") as f:
            return f.read()[-count:]

    def asked_again(self, door):
        self.again[door] = self.again.get(door, 0) + 1

    # ---- HTTP
    def http(self, method, path, body=None, key="operator"):
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=15)
        try:
            link.request(method, path, json.dumps(body) if body is not None else None, {"Authorization": "Bearer " + KEYS[key], "Content-Type": "application/json"})
            r = link.getresponse()
            return r.status, r.read()
        finally:
            link.close()

    def status(self):
        code, said = self.http("GET", "/api/status", key="viewer")
        must("GET /api/status", code == 200, said)
        return json.loads(said)

    def post(self, path, **body):
        """Asks again with the same key while the answer is that the outcome is not known (503)."""
        body["idempotency_key"] = "kit-%d" % next(self.serial)
        for _ in range(20):
            code, said = self.http("POST", path, body)
            if code != 503:
                break
            self.asked_again("HTTP")
            time.sleep(0.2)
        if code != 200:
            raise Refused("%s: %d %s" % (path, code, said[:300]))
        return json.loads(said)

    # ---- the command line
    def cli(self, *words, key="admin", text=None):
        return subprocess.run([BIN + "/freemix-cli", *words], input=text, capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=KEYS[key]))

    def remote(self, *words, key="admin"):
        """One command of `freemix-cli remote`. A change whose outcome is not known is repeated with its key."""
        where = ["remote", "127.0.0.1:%d" % self.control, *words]
        r = self.cli(*where, key=key)
        if r.returncode:
            raise (Unknown if r.returncode == 3 else Refused)("%s: %s" % (" ".join(words)[:200], (r.stderr + r.stdout).strip()[-600:]))
        return r.stdout

    def agent(self, method, key="admin", **values):
        """A read. One that failed on its way, which the answer calls retryable, is made again."""
        for _ in range(10):
            r = self.cli("agent", "call", method, "-", "--control", "127.0.0.1:%d" % self.control, "--grant", "graphics-read",
                         *(["--project", self.project] if self.project else []), key=key, text=json.dumps(values))
            if r.returncode == 0:
                return json.loads(r.stdout)
            if not self.reason(r).get("retryable"):
                break
            self.asked_again("agent's read")
            time.sleep(0.2)
        raise Refused("%s: %s" % (method, (r.stderr + r.stdout).strip()[-700:]))

    @staticmethod
    def reason(r):
        """What an agent is told of a call that failed."""
        try:
            return json.loads((r.stderr + r.stdout).strip())
        except ValueError:
            return {}

    def order(self, method, grant="edit", key="admin", **values):
        """A method that changes the show, on the revision just read, asked again with its key if nobody knows what became of it."""
        said = ""
        for _ in range(30):
            now = self.agent("show.get")
            wanted = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey="kit.%d" % next(self.serial))
            for _ in range(20):
                r = self.cli("agent", "call", method, "-", "--control", "127.0.0.1:%d" % self.control, "--project", self.project, "--grant", "graphics-read", "--grant", grant, key=key, text=json.dumps(wanted))
                if r.returncode == 0:
                    return json.loads(r.stdout)
                said, why = (r.stderr + r.stdout).strip(), self.reason(r)
                # The same key again never acts twice.
                if not why.get("unknown") and not why.get("retryable"):
                    break
                self.asked_again("agent")
                time.sleep(0.2)
            else:
                break
            # Somebody else changed the show since it was read. Nothing was applied, so it is a new order on the new revision.
            moved = why.get("currentRevision") not in (None, now["revision"])
            if not (why.get("code") == "revision_conflict" or why.get("code") == "conflict" and moved):
                raise Refused("%s: %s" % (method, said[:900]))
        raise Unknown("%s: %s" % (method, said[:900]))

    # ---- vMix over TCP
    def vmix_say(self, text):
        """One request on a line that stays open. The answer without its line end; for XML the document. If the daemon closes the
        line, a question is asked again on a new one and counted; what became of an order is then unknown."""
        for fresh in (self.line is None, True):
            if fresh:
                sock = socket.create_connection(("127.0.0.1", self.vmix), timeout=15)
                self.line = sock.makefile("rwb")
                sock.close()
                self.line.readline()                 # VERSION OK
            try:
                self.line.write(text.encode() + b"\r\n")
                self.line.flush()
                head = self.line.readline().decode().strip()
            except OSError:
                head = ""
            if head:
                break
            self.line = None
            self.asked_again("a vMix line that was closed")
            if text.startswith("FUNCTION"):
                raise Unknown("the vMix line closed after " + text)
        must("vMix answers " + text, head != "", self.tail())
        if head.startswith("XML ") and text == "XML":
            return self.line.read(int(head.split()[1])).decode()
        return head

    def function(self, name, **parameters):
        for _ in range(50):
            said = self.vmix_say("FUNCTION %s %s" % (name, urllib.parse.urlencode(parameters)))
            if "journal_busy" not in said:
                break
            self.asked_again("vMix")                 # "this one was not taken, try again in a moment"
            time.sleep(0.2)
        if not said.startswith("FUNCTION OK"):
            raise (Unknown if "unknown" in said.lower() and "function" not in said[12:].lower() else Refused)(said)

    def vmix_state(self):
        """(Program, Preview) of the state document, as numbers in the list of inputs."""
        root = ET.fromstring(self.vmix_say("XML"))
        return int(root.findtext("active")), int(root.findtext("preview"))

    def tally(self):
        """One digit for each input in the order of the list: 1 on air, 2 on Preview, 0 neither."""
        return self.vmix_say("TALLY").split()[-1]

    # ---- OSC
    def osc_send(self, name, revision, request, selected="-"):
        def text(s):
            raw = s.encode() + b"\0"
            return raw + b"\0" * (-len(raw) % 4)
        packet = text("/freemix/user/" + name) + text(",ssss") + b"".join(map(text, (KEYS["operator"], request, str(revision), selected)))
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
            s.sendto(packet, ("127.0.0.1", self.osc))

    # ---- a console key
    def keymap(self, *words, key="operator"):
        return self.cli("keymap", WORK + "/keymap.json", *words, key=key)

    def press(self, *keys):
        r = self.keymap("press", *keys, "--control", "127.0.0.1:%d" % self.control)
        if r.returncode:
            said = (r.stderr + r.stdout).strip()
            raise (Unknown if r.returncode == 3 or "not known" in said or "unknown" in said else Refused)("key %s: exit %d %s" % (" ".join(keys), r.returncode, said[-500:]))

    def holes(self):
        """What the daemon's log says at its end of each recorder and stream that is short: {name: ticks it repeated in silence}.
        `late` counts for each the pictures that its encoder came too late for: the one before stands in their place, or nothing;
        `lost` is how many of them left nothing, so that the file is shorter."""
        with open(self.log, errors="replace") as f:
            rows = re.findall(r"freemixd: (\w+ \d+): could not keep up: (\d+) pictures repeated, (\d+) of them silent, (\d+) ticks lost", f.read())
        self.late = {name: int(repeated) - int(silent) + int(lost) for name, repeated, silent, lost in rows}
        self.lost = {name: int(lost) for name, _, _, lost in rows}
        return {name: int(silent) for name, _, silent, _ in rows}

    def stop(self):
        # What each movie lacked: one underrun is one tick without a picture of it.
        rows = json.loads(self.http("GET", "/api/media/status", key="viewer")[1])["inputs"]
        self.starved = {r["input"]: r["underruns"] for r in rows if r.get("underruns")}
        self.p.send_signal(signal.SIGTERM)
        try:
            code = self.p.wait(60)
        except subprocess.TimeoutExpired:
            code = "still running after 60 s"
        return check("the daemon ends by itself", code == 0, "" if code == 0 else "%s %s" % (code, self.tail()))


class Session(Control):
    """A control session that is told of each change, as Studio is, and says that it lives."""

    def __init__(self, port, role="Viewer"):
        super().__init__(port, KEYS[role.lower()], role=role)
        self.program = self.preview = None

    def line(self, until):
        message = super().line(until)
        said = message.get("Server", {}).get("0")
        if isinstance(said, dict) and "Heartbeat" in said:
            beat = said["Heartbeat"]["0"]
            self.raw(json.dumps({"Client": {"0": {"HeartbeatAcknowledgement": {"0": {
                "server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.monotonic() * 1000)}}}}}).encode() + b"\n")
        return message

    def heard(self, kind, body):
        """Keeps what a message says of the buses. An event names what was ordered: a fade is told once, when it begins."""
        if kind == "Snapshot":
            self.program, self.preview = body["desired_program"], body["desired_preview"]
        elif kind == "DurableEventBatch":
            for event in body["events"]:
                said = json.loads(event["payload"])
                if "DesiredSwitcher" in said:
                    self.program, self.preview = said["DesiredSwitcher"]["program"], said["DesiredSwitcher"]["preview"]

    def wall(self, slot, width, height, view="Multiview"):
        """One picture of a MultiView: (show frame, when it was here, its QOI file). Asked again when this session asks too often."""
        for turn in range(100):
            self.count += 1
            name, parts = "wall%d" % self.count, []
            self.raw(json.dumps({"Client": {"0": {"MultiviewFrameRequest": {"0": {
                "protocol": version(), "request_id": name, "slot": slot, "view": view, "width": width, "height": height}}}}}).encode() + b"\n")
            until = time.monotonic() + 20
            while True:
                kind, body = self.answer(until - time.monotonic())
                if kind == "Error" or body.get("request_id") == name:
                    if kind != "MultiviewFrame":
                        break
                    parts.append(body["data"])
                    if len(parts) == body["parts"]:
                        must("the parts of a wall come in order", body["part"] == body["parts"] - 1, body["part"])
                        return body["frame"], time.monotonic(), b"".join(base64.urlsafe_b64decode(p + "=" * (-len(p) % 4)) for p in parts)
            must("the daemon gives the picture of wall %d" % slot, "resource_exhausted" in json.dumps(body), body)
            time.sleep(0.1)
        must("the daemon gives the picture of wall %d" % slot, False, "refused 100 times")

    def buses(self):
        for kind, body in self.told(0.02):
            self.heard(kind, body)
        return self.program, self.preview
