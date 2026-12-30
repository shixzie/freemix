"""See ceiling_outputs.sh."""
import array, atexit, copy, http.client, json, math, os, random, re, signal, socket, struct, subprocess, sys, threading, time, urllib.request, wave
from ceiling_hostile import RATE, hostile
from decklink_fixture import standin

BIN, WORK, OPERATOR, VIEWER, PACAT = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER", "PACAT"))
PART, PAUSE, HEAR = 1.0, 0.5, 14   # one round of the six sounds is 9 s
ROUND = 6 * (PART + PAUSE) * RATE * 0.9
KINDS = ("omt", "cards", "virtual", "intercom", "returns")
# What the way behind the limiter may add. OMT carries the samples; the card and the page round them to 16 bits; PipeWire and
# the node follow the clock of a sound device.
SLACK = {"omt": 0.1, "cards": 0.1, "intercom": 0.1, "virtual": 0.3, "returns": 0.5}
RUNNING = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def until(test, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.1)
    return test()


def ports(n):
    held = []
    while len(held) < n:
        s = socket.socket()
        try:
            s.bind(("127.0.0.1", random.randrange(20000, 30000)))
        except OSError:
            continue
        held.append(s)
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def start(name, words, env=None):
    log = open("%s/%s.log" % (WORK, name), "wb")
    p = subprocess.Popen(list(map(str, words)), stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    p.path = log.name
    RUNNING.append(p)
    return p


def text(p):
    with open(p.path, errors="replace") as f:
        return f.read()


@atexit.register
def clear():
    for p in RUNNING:
        if p.poll() is None:
            p.kill()


class Omt(threading.Thread):
    """A receiver that asks for sound alone (pkgs/network/omt_wire.blood): 16 bytes of header, 24 more for sound, then planes of f32."""
    def __init__(self, port):
        super().__init__(daemon=True)
        self.s = socket.create_connection(("127.0.0.1", port), 10)
        ask = b'<OMTSubscribe Audio="true" />'
        self.s.sendall(struct.pack("<BBqHi", 1, 1, 0, 0, len(ask)) + ask)
        self.left, self.stamps, self.on, self.why = array.array("f"), [], True, None
        self.start()

    def take(self, n):
        out = b""
        while len(out) < n:
            part = self.s.recv(n - len(out))
            if not part:
                raise OSError("the source closed")
            out += part
        return out

    def run(self):
        try:
            while self.on:
                version, kind, stamp, _, size = struct.unpack("<BBqHi", self.take(16))
                body = self.take(size)
                if version != 1 or kind != 4:
                    continue
                codec, rate, count, channels, active, _ = struct.unpack_from("<4sIIIII", body)
                if codec != b"FPA1" or rate != RATE or channels != 2:
                    raise OSError("not stereo sound: %r" % ((codec, rate, channels),))
                self.stamps.append((stamp, count))
                self.left.frombytes(body[24:24 + 4 * count] if active & 1 else bytes(4 * count))
        except (OSError, struct.error) as e:
            if self.on:
                self.why = repr(e)

    def close(self):
        self.on = False
        self.s.shutdown(socket.SHUT_RDWR)
        self.join(5)
        return self.left


class Page(threading.Thread):
    """The packets of the listening page, every 20 ms, with a viewer's key."""
    def __init__(self, port):
        super().__init__(daemon=True)
        self.link, self.left, self.on, self.why, self.lost = http.client.HTTPConnection("127.0.0.1", port, timeout=10), array.array("f"), True, None, 0
        self.start()

    def run(self):
        after = 0
        try:
            while self.on:
                self.link.request("GET", "/api/monitor/intercom?channel=1&after=%d" % after, headers={"Authorization": "Bearer " + VIEWER})
                r = self.link.getresponse()
                body = r.read()
                if r.status not in (200, 204):
                    raise OSError("status %d" % r.status)
                for at in range(0, len(body), 1936):
                    serial, _ = struct.unpack_from("<QQ", body, at)
                    lost = serial - after - 1 if after else 0
                    self.lost += lost
                    self.left.extend([0.0] * (960 * min(lost, 20)))   # a hole, for `clean`
                    after = serial
                    self.left.extend(v / 32768 for v in struct.unpack_from("<960h", body, at + 16))
                time.sleep(0.02)
        except (OSError, struct.error, http.client.HTTPException) as e:
            self.why = repr(e)

    def close(self):
        self.on = False
        self.join(5)
        return self.left


class Device(threading.Thread):
    """What a PulseAudio source gives."""
    def __init__(self, source):
        super().__init__(daemon=True)
        self.p = subprocess.Popen(["parec", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=20", "--device=" + source], stdout=subprocess.PIPE)
        RUNNING.append(self.p)
        self.left, self.why = array.array("f"), None
        self.start()

    def run(self):
        while len(b := self.p.stdout.read(4800 * 8)) == 4800 * 8:
            self.left.extend(array.array("f", b)[0::2])

    def close(self):
        self.p.terminate()
        self.join(5)
        return self.left


def whole(x):
    """From the first pause to the last one: a piece that begins or ends in a sound has a step that nobody sent."""
    size = 480
    quiet = [max(map(abs, x[i:i + size]), default=1) < 0.0005 for i in range(0, len(x) - size, size)]
    still = [i for i in range(len(quiet) - 10) if all(quiet[i:i + 10])]
    return x[(still[0] + 5) * size:(still[-1] + 5) * size] if still else x[:0]


def clean(x):
    """The longest whole stretch in which nothing ran dry, and how many holes there are. A tone that breaks off where PipeWire, the
    node or the daemon had no sound rings up to 1.1 dB over its peak, which is no fault of the ceiling. A hole is a silence of
    a millisecond or more that is shorter than the pauses between the sounds, which have none in them."""
    cuts, still = [0], 0
    for i, v in enumerate(x):
        if abs(v) < 0.0005:
            still += 1
            continue
        if RATE // 1000 <= still < 0.9 * PAUSE * RATE and still < i:
            cuts += [i - still, i]
        still = 0
    cuts.append(len(x))
    return max((whole(x[a:b]) for a, b in zip(cuts[::2], cuts[1::2])), key=len), len(cuts) // 2 - 1


def peak(name, x):
    """The highest true peak that FFmpeg finds, in dBTP, and when."""
    path = "%s/%s.f32" % (WORK, name)
    with open(path, "wb") as f:
        x.tofile(f)
    r = subprocess.run(["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-f", "f32le", "-ar", str(RATE), "-ac", "1", "-i", path,
                        "-af", "ebur128=peak=true:metadata=1,ametadata=print:file=-", "-f", "null", "-"], capture_output=True, text=True)
    found, now = [], 0.0
    for line in r.stdout.splitlines():
        at = re.search(r"pts_time:([\d.]+)", line)
        now = float(at.group(1)) if at else now
        level = re.search(r"true_peaks_ch\d=([\d.]+)", line)
        if level:
            found.append((float(level.group(1)), -now))
    check("%s: FFmpeg reads it" % name, r.returncode == 0 and found, r.stderr[-300:] if not found else "")
    top, at = max(found)
    return 20 * math.log10(max(top, 1e-6)), -at


def api(port, path):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (port, path), headers={"Authorization": "Bearer " + VIEWER})
    try:
        with urllib.request.urlopen(q, timeout=10) as r:
            return json.load(r)
    except OSError:
        return {}


def make(name, sounds, ceiling):
    path = "%s/%s.freemix" % (WORK, name)
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(path + "/assets")
    x = array.array("h")
    for _, part in sounds:
        for v in part:
            s = max(-32768, min(32767, round(v * 32767)))
            x.append(s)
            x.append(s)
        x.extend([0] * round(RATE * PAUSE * 2))
    with wave.open(path + "/assets/hostile.wav", "wb") as w:
        w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE)
        for _ in range(20):
            w.writeframes(x.tobytes())
    with open(path + "/project.json") as f:
        whole_project = json.load(f)
    p = whole_project["project"]
    if ceiling is None:
        del p["output_ceilings"]
    for row in p["inputs"]:
        if row["id"]["value"] == 1:
            row["kind"] = {"Media": {"asset_uri": "asset://hostile.wav"}}
        if row["id"]["value"] == 3:
            row["kind"] = {"Device": {"stable_key": "relay:cam:av:video:uid:Talker-1", "capture": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1}, "audio_device": "relay"}}}
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
    if 2 not in [o["id"]["value"] for o in p["outputs"]]:
        p["outputs"].append(dict(copy.deepcopy(p["outputs"][0]), id={"value": 2}, name="Return"))
    with open(path + "/project.json", "w") as f:
        json.dump(whole_project, f)
    for kind in KINDS if ceiling is not None else ():
        r = subprocess.run([BIN + "/freemix-cli", "output-ceiling", path, kind, str(ceiling)], capture_output=True, text=True)
        check("%s: output-ceiling %s %s" % (name, kind, ceiling), r.returncode == 0, r.stderr.strip()[-200:])
    return path


def run(name, sounds, ceiling):
    """The left side of each output as it arrives, and the state of the show while it did."""
    path = make(name, sounds, ceiling)
    web, control, relay, omt = ports(4)
    studio, keys, cards = ("%s/%s-%s" % (WORK, name, what) for what in ("studio", "node", "cards"))
    ffmpeg = standin(cards, ["pgm"])
    said = lambda *w: subprocess.run(list(map(str, w)), check=True, capture_output=True, text=True).stdout.strip()
    code = said(BIN + "/freemixd", "relay", "code", "--dir", studio)
    mine = said(BIN + "/freemix-capture-node", "relay-code", "--key-dir", keys)
    said(BIN + "/freemixd", "relay", "approve", "--dir", studio, "--node-id", "cam", "--code", mine, "--sources", "camera")
    with open("%s/%s-relay.json" % (WORK, name), "w") as f:
        json.dump({"version": 1, "port": relay, "sealed": studio, "returns": [{"node": "cam", "output": 2}]}, f)
    d = start(name, [BIN + "/freemixd", "serve", path, "--port", web, "--control-listen", "127.0.0.1:%d" % control, "--native-media", "--allow-capture", 3, "--capture-relay", f.name,
                     "--omt-output", "program=127.0.0.1:%d" % omt,
                     "--device-ffmpeg", "dl=%s" % ffmpeg, "--device-adapter", "dl=%s/freemix-adapter-decklink" % BIN, "--device-output", "1=dl/pgm/out,320x180@30:nv12:audio=2,program",
                     "--virtual-camera", "1=program,audio=required", "--virtual-camera-component", BIN + "/freemix-desktop"],
              dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
    state = lambda: api(web, "/api/media/status")
    check("%s: the daemon starts" % name, until(lambda: d.poll() is not None or state(), 60) and d.poll() is None, "" if d.poll() is None else text(d)[-600:])
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % control, "intercom", "set", "1", "name=Program", "feed=master", "page=on"],
                       env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR), capture_output=True, text=True, timeout=30)
    check("%s: a channel carries Master to a page" % name, r.returncode == 0, (r.stdout + r.stderr).strip()[-300:])
    node = start(name + "-node", [BIN + "/freemix-capture-node", "relay", "--studio", "127.0.0.1:%d" % relay, "--studio-code", code, "--key-dir", keys, "--node-id", "cam",
                                  "--camera-helper", WORK + "/talker", "--camera", "av:video:uid:Talker-1", "--microphone", "av:audio:uid:Mic-1",
                                  "--speaker", "pulse:fm_speaker", "--speaker-player", PACAT])
    card = lambda s: next((row["device"] for row in s.get("device_ports", [])), {})
    camera = lambda s: next(iter(s.get("virtual_cameras", [])), {})
    returns = lambda s: next(iter((s.get("relay") or {}).get("returns", [])), {})
    mic = "freemix-virtual-1-microphone"
    ready = lambda s: card(s).get("state") == "running" and camera(s).get("state") == "live" and returns(s).get("blocks", 0) > 20 and \
        mic in subprocess.run(["pactl", "list", "short", "sources"], capture_output=True, text=True).stdout
    check("%s: the card, the virtual camera and the node play" % name, until(lambda: ready(state()), 60), json.dumps([card(state()), camera(state()), returns(state())]) + text(d)[-300:] + text(node)[-300:])
    for turn in range(1, 4):
        ears = {"omt": Omt(omt), "virtual": Device(mic), "returns": Device("fm_speaker.monitor"), "intercom": Page(web)}
        time.sleep(HEAR)
        now = state()
        got = {kind: ear.close() for kind, ear in ears.items()}
        for kind, ear in ears.items():
            check("%s: %s was heard to the end" % (name, kind), not ear.why, ear.why or "")
        dry = ["%s %d holes" % (kind, clean(x)[1]) for kind, x in got.items() if len(clean(x)[0]) < ROUND]
        if not dry:
            break
        print("info %s: turn %d had no whole round without a hole: %s" % (name, turn, ", ".join(dry)), flush=True)
    stamps = ears["omt"].stamps
    for p, what in ((node, "the node"), (d, "the daemon")):
        p.send_signal(signal.SIGTERM)
        try:
            ended = p.wait(30)
        except subprocess.TimeoutExpired:
            ended = None
        check("%s: %s ends cleanly" % (name, what), ended == 0, "" if ended == 0 else "%s %s" % (ended, text(p)[-600:]))
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", cards + "/pgm.nut", "-map", "0:a", "-f", "f32le", "-ac", "2", "-"], capture_output=True).stdout
    both = array.array("f")
    both.frombytes(raw[:len(raw) // 8 * 8])
    got["cards"] = both[0::2]
    return got, card(now), camera(now), stamps


for n in range(1, int(os.environ.get("FM_RUNS", "3")) + 1):
    print("--- run %d" % n, flush=True)
    sounds = hostile(random.Random(n), PART)
    before = {}
    for name, ceiling in (("old-%d" % n, None), ("low-%d" % n, -6)):
        got, card, camera, stamps = run(name, sounds, ceiling)
        print("info %s: card %s; camera %s" % (name, json.dumps(card), json.dumps(camera)))
        for kind in KINDS:
            x, holes = clean(got[kind])
            check("%s: %s got a whole round of the sounds without a hole (a red here is the load or a source that runs dry, not the ceiling)" % (name, kind),
                  len(x) >= ROUND, "%.1f s of %.1f s, %d holes" % (len(x) / RATE, len(got[kind]) / RATE, holes))
            found, at = peak("%s-%s" % (name, kind), x)
            if ceiling is None:
                check("%s: without a ceiling %s sounds as before" % (name, kind), found > 1.0, "%.2f dBTP" % found)
                before[kind] = found
            else:
                check("%s: no true peak of %s over %.1f dBTP" % (name, kind, ceiling), found <= ceiling + SLACK[kind], "%.2f dBTP at %.1f s; %.2f without a ceiling" % (found, at, before[kind]))
                check("%s: and the limiter was at work on %s, not the volume" % (name, kind), found > ceiling - 1, "%.2f dBTP" % found)
        late = 73 if ceiling is not None else None
        check("%s: the card's and the camera's rows say how late their sound is" % name, card.get("limiter_frames") == late and camera.get("limiter_frames") == late, [card.get("limiter_frames"), camera.get("limiter_frames")])
        # The stamps, in steps of 100 ns, follow the sound without a hole or a jump.
        steps = [b - a - round(count * 1e7 / RATE) for (a, count), (b, _) in zip(stamps, stamps[1:])]
        check("%s: every OMT block begins where the last one ended" % name, len(steps) > 100 and max(map(abs, steps)) <= 2, "%d blocks, %d steps off at most" % (len(stamps), max(map(abs, steps), default=-1)))
print("PASS ceiling_outputs")
