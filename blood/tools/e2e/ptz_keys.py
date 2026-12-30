"""Camera keys and camera buttons against the real freemixd. See ptz_keys.sh, ptz_surface.sh and ptz_keys_x11.sh.

Usage: ptz_keys.py keys|surface|x11 BIN WORK PORT CONTROL
The camera is a model with motors: it speaks VISCA over UDP and notes what arrives and when. It judges by the motors, not by
what the daemon says. No real camera takes part.
"""
import ctypes, json, os, secrets, signal, socket, subprocess, sys, threading, time, traceback, tty, urllib.error, urllib.request

LEASE, RENEW = 0.5, 0.15


class Camera:
    PLACES = {0: (0, 0), 1: (-300, 100), 2: (200, -80), 3: (700, 150)}

    def __init__(self):
        self.wire = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.wire.bind(("127.0.0.1", 0))
        self.port, self.lock = self.wire.getsockname()[1], threading.Lock()
        self.place, self.speed, self.at = [0.0, 0.0], (0, 0, 0), time.monotonic()
        self.log = []          # (time, what, value), in the order of arrival
        self.marks, self.read = 0, threading.Event()
        threading.Thread(target=self.serve, daemon=True).start()

    def settle(self):
        now = time.monotonic()
        for i in (0, 1): self.place[i] += self.speed[i] * (now - self.at) * 10
        self.at = now

    def drive(self, speed):
        self.settle()
        if speed != self.speed or speed == (0, 0, 0): self.log.append((time.monotonic(), "drive", speed))
        self.speed = speed

    def go(self, what, value, place):
        self.settle()
        self.speed, self.place = (0, 0, 0), [float(x) for x in place]
        self.log.append((time.monotonic(), what, value))

    def serve(self):
        while True:
            packet, peer = self.wire.recvfrom(256)
            if packet == b"mark%d" % self.marks: self.read.set(); continue
            kind, body, serial = packet[:2], packet[8:], packet[4:8]

            def say(payload, code=b"\x01\x11"): self.wire.sendto(code + len(payload).to_bytes(2, "big") + serial + payload, peer)

            def nibbles(v): return bytes((int(v) & 0xFFFF) >> s & 15 for s in (12, 8, 4, 0))

            def signed(b):
                v = b[0] << 12 | b[1] << 8 | b[2] << 4 | b[3]
                return v - 65536 if v > 32767 else v

            with self.lock:
                if kind == b"\x02\x00":
                    say(b"\x01", b"\x02\x01"); continue
                if body[1:2] == b"\x09":
                    self.settle()
                    answer = {b"\x06\x12": nibbles(self.place[0]) + nibbles(self.place[1]), b"\x04\x47": bytes(4), b"\x04\x00": b"\x02"}.get(body[2:4], b"\x02")
                    say(b"\x90\x50" + answer + b"\xff"); continue
                if body[1:4] == b"\x01\x06\x01":
                    pan = {1: -body[4], 2: body[4]}.get(body[6], 0)
                    tilt = {1: body[5], 2: -body[5]}.get(body[7], 0)
                    self.drive((pan, tilt, self.speed[2]))
                elif body[1:4] == b"\x01\x04\x07":
                    way = body[4] >> 4
                    self.drive((self.speed[0], self.speed[1], {2: 1 + (body[4] & 15), 3: -1 - (body[4] & 15)}.get(way, 0)))
                elif body[1:5] == b"\x01\x04\x3f\x02": self.go("recall", body[5], self.PLACES.get(body[5], (0, 0)))
                elif body[1:4] == b"\x01\x06\x04": self.go("home", None, (0, 0))
                elif body[1:4] == b"\x01\x06\x02": self.go("place", (signed(body[6:10]), signed(body[10:14])), (signed(body[6:10]), signed(body[10:14])))
                say(b"\x90\x41\xff")
                say(b"\x90\x51\xff")

    def caught_up(self):
        """Waits until this model has read all that was sent to it before now. The daemon sends an order before it answers the
        command, and one socket keeps the order of its packets, but on a busy computer the thread above reads them later."""
        self.read.clear(); self.marks += 1
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s: s.sendto(b"mark%d" % self.marks, ("127.0.0.1", self.port))
        if not self.read.wait(10): fail("the model camera does not read its socket")

    def moving(self):
        with self.lock: return self.speed != (0, 0, 0)

    def since(self, t, what=None):
        with self.lock: return [x for x in self.log if x[0] >= t and (what is None or x[1] == what)]

    def runs(self, t):
        """The times during which the motors ran, as (start, end, speeds)."""
        out, begun, speeds = [], None, []
        for at, what, value in self.since(t):
            on = what == "drive" and value != (0, 0, 0)
            if on and begun is None: begun, speeds = at, []
            if on: speeds.append(value)
            if not on and begun is not None: out.append((begun, at, speeds)); begun = None
        if begun is not None: out.append((begun, None, speeds))
        return out


MODE, BIN, WORK, PORT, CONTROL = sys.argv[1], sys.argv[2], sys.argv[3], int(sys.argv[4]), sys.argv[5]
BUNDLE, LOG, KEYS, FILE = WORK + "/show.freemix", WORK + "/daemon.log", WORK + "/keymap.json", WORK + "/surfaces.json"
TOKENS = {role: secrets.token_hex(32) for role in ("operator", "viewer", "admin")}
BASE = dict({k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}, HOME=WORK, XDG_STATE_HOME=WORK + "/state")
children = []
LIBC = ctypes.CDLL(None)


def stop():
    for c in children[::-1]:
        if c.poll() is None:
            c.terminate()
            try: c.wait(15)
            except subprocess.TimeoutExpired: c.kill(); c.wait()


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    if os.path.exists(LOG): print("--- %s\n%s" % (LOG, "".join(open(LOG, errors="replace").readlines()[-20:])), file=sys.stderr)
    print("--- the camera heard\n" + "\n".join("%.3f %s %r" % (t - START, w, v) for t, w, v in camera.log[-20:]), file=sys.stderr)
    stop(); sys.stderr.flush(); os._exit(1)


def tie(parent=os.getpid(), number=signal.SIGKILL):
    """Ends this process when its parent ends, also if that happened a moment ago."""
    LIBC.prctl(1, number)      # PR_SET_PDEATHSIG
    if os.getppid() != parent: os._exit(1)


def guard():
    """Nothing may leave a daemon behind: not an exception, not a signal, and not even a kill of this script."""
    tie(os.getppid(), signal.SIGTERM)
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP): signal.signal(number, lambda n, _: fail("ended by signal %d" % n))
    sys.excepthook = lambda *broken: (traceback.print_exception(*broken), fail("the script itself broke"))


def need(what, text):
    if not what: fail(text)


def ok(text): print("PASS " + text, flush=True)


def wait(text, seconds, what):
    end = time.monotonic() + seconds
    while True:
        got = what()
        if got: return got
        if time.monotonic() > end: fail(text)
        time.sleep(0.02)


def cli(*words, role="operator", bad=False):
    r = subprocess.run([BIN + "/freemix-cli", *map(str, words)], capture_output=True, text=True, timeout=60, env=dict(BASE, FREEMIX_CONTROL_TOKEN=TOKENS[role]))
    if not bad: need(r.returncode == 0, "freemix-cli %s: %d %s%s" % (" ".join(map(str, words)), r.returncode, r.stdout, r.stderr))
    camera.caught_up()
    return r


def remote(*words, **more): return cli("remote", CONTROL, *words, **more)


def pressing(*words, role="operator"):
    c = subprocess.Popen([BIN + "/freemix-cli", "keymap", KEYS, "press", "--control", CONTROL, *words], stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True, preexec_fn=tie, env=dict(BASE, FREEMIX_CONTROL_TOKEN=TOKENS[role]))
    children.append(c)
    return c


def ended(c, code, text):
    try: out, err = c.communicate(timeout=30)
    except subprocess.TimeoutExpired: fail(text + ": the command does not end")
    need(c.returncode == code, "%s: exit %d and not %d: %s%s" % (text, c.returncode, code, out, err))
    camera.caught_up()
    return out + err


def ready(): return " ready resting" in remote("ptz", "status").stdout


def serve(*more):
    env = dict(BASE, FREEMIX_OPERATOR_TOKEN=TOKENS["operator"], FREEMIX_VIEWER_TOKEN=TOKENS["viewer"], FREEMIX_ADMIN_TOKEN=TOKENS["admin"])
    d = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--port", str(PORT), "--control-listen", CONTROL, "--native-media", "--ptz", "2=127.0.0.1:%d,presets=4" % camera.port, *more],
                         stdin=subprocess.DEVNULL, stdout=open(LOG, "ab"), stderr=subprocess.STDOUT, env=env, preexec_fn=tie)
    children.append(d)

    def up():
        if d.poll() is not None: fail("the daemon ended with %d" % d.returncode)
        r = urllib.request.Request("http://127.0.0.1:%d/api/status" % PORT, headers={"Authorization": "Bearer " + TOKENS["viewer"]})
        try: return urllib.request.urlopen(r, timeout=5).status == 200
        except OSError: return False
    wait("the daemon is ready", 90, up)
    wait("the camera is ready", 20, ready)
    return d


def halt(d):
    d.send_signal(signal.SIGTERM)
    try: code = d.wait(30)
    except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")
    need(code == 0, "the daemon ended with %d" % code)


START = time.monotonic()
camera = Camera()


def keys():
    for key, does in (("F1", "camera left 500 2"), ("F2", "camera up 500 2"), ("F3", "camera recall 3 2"), ("F4", "camera stop 2"), ("F5", "camera store id:50"), ("F6", "camera go id:50"),
                      ("F7", "camera home 2"), ("F8", "camera recall 1 2"), ("F9", "camera right 1000 id:50"), ("F10", "camera left 500 3"), ("F11", "camera recall 9 2"), ("WheelUp", "camera zoom-in 500 2")):
        cli("keymap", KEYS, "set", key, does)
    need(cli("keymap", KEYS, "set", "F12", "camera left 1001 2", bad=True).returncode != 0, "a speed of 1001 was taken")
    daemon = serve()
    remote("input", "add", 50, "Shot", "virtual:2", role="admin")

    t = time.monotonic()
    said = ended(pressing("F1", "hold=1500"), 0, "a held key")
    need("camera left 500 2" in said, said)
    runs = camera.runs(t)
    need(len(runs) == 1 and runs[0][1] and runs[0][2][0][0] < 0 and all(s[1:] == (0, 0) for s in runs[0][2]), "one move to the left: %r" % runs)
    took = runs[0][1] - runs[0][0]
    print("    held for 1.5 s, the motor ran for %.2f s" % took)
    need(1.2 <= took <= 1.6, "a key held for 1.5 s moved it for %.2f s" % took)
    ok("a held key moves the camera past its lease, and the release stops it")

    t = time.monotonic()
    ended(pressing("F1", "F2", "hold=500"), 0, "two held keys")
    need(any(s[0] < 0 and s[1] > 0 for r in camera.runs(t) for s in r[2]) and not camera.moving(), "two keys make a diagonal: %r" % camera.runs(t))
    ok("two held keys move both axes")

    t = time.monotonic()
    ended(pressing("F1"), 0, "a tap")
    # The command ends when the daemon has taken the press; the stop comes after it, and how long after is judged below.
    wait("a key without a release never stopped the camera", 5, lambda: camera.runs(t) and not camera.moving())
    runs = camera.runs(t)
    need(len(runs) == 1 and runs[0][1] and runs[0][1] - runs[0][0] <= 0.45, "a key without a release: %r" % runs)
    ended(pressing("F9", "hold=300"), 0, "a key of the virtual input")
    need(camera.runs(t) and camera.runs(t)[-1][2][0][0] > 0, "the virtual input's camera did not move")
    ok("a press without a release ends by itself, and a virtual input moves its camera")

    # Killed like a console that lost its power: nobody releases the key.
    wait("ready", 10, ready)
    t = time.monotonic()
    c = pressing("F1", "hold=20000")
    wait("it moves", 10, camera.moving); time.sleep(0.8)
    dead = time.monotonic(); c.kill(); c.wait()
    wait("the camera stops after its console died", 5, lambda: not camera.moving())
    end = camera.runs(t)[-1][1]
    print("    the console died, and the motor stopped %.2f s later" % (end - dead))
    need(end - dead <= LEASE + 0.3, "it ran on for %.2f s" % (end - dead))
    ok("a console that dies with a key held cannot leave the camera moving")

    wait("ready", 10, ready)
    c = pressing("F1", "hold=3000")
    wait("it moves", 10, camera.moving); time.sleep(0.5)
    t = time.monotonic()
    other = ended(pressing("F9", "hold=300"), 1, "a second operator's key")
    need("another operator" in other and camera.moving() and not camera.since(t), "the first operator keeps the camera: %s %r" % (other, camera.since(t)))
    ok("a second operator's key is refused while the first holds the camera")
    ended(pressing("F4"), 0, "a second operator's stop")
    need(not camera.moving(), "anyone may stop")
    t = time.monotonic()
    first = ended(c, 1, "the first operator's key")
    need(not [x for x in camera.since(t, "drive") if x[2] != (0, 0, 0)], "it moved again after another's stop: %r" % camera.since(t))
    ok("anyone's stop ends a held key, which stays without effect")

    wait("ready", 10, ready)
    t = time.monotonic()
    ended(pressing("F3"), 0, "a preset")
    wait("the preset arrives", 5, lambda: [x[2] for x in camera.since(t, "recall")] == [3])
    wait("ready", 10, ready)
    text = ended(pressing("F6"), 1, "a position that nobody kept")
    need("keeps no camera position" in text, text)
    need("not sent" in ended(pressing("F5"), 1, "an operator keeps no position"), "an operator edited the show")
    ended(pressing("F5", role="admin"), 0, "keeping a position")
    ended(pressing("F8"), 0, "another preset"); wait("ready", 10, ready)
    ended(pressing("F6"), 0, "back to the kept position")
    wait("it goes to the kept position", 5, lambda: [x[2] for x in camera.since(t, "place")] == [(700, 150)])
    wait("ready", 10, ready)
    ended(pressing("F7"), 0, "home")
    wait("home arrives", 5, lambda: camera.since(t, "home"))
    ok("a preset, home and a kept position arrive, each once: %r" % [x[2] for x in camera.since(t, "recall")])

    wait("ready", 10, ready)
    t = time.monotonic()
    need("not sent" in ended(pressing("F1", "hold=300", role="viewer"), 1, "a viewer's key"), "a viewer")
    need("not granted" in ended(pressing("F10", "hold=300"), 1, "an input without a camera"), "input 3 has no camera")
    ended(pressing("F11"), 1, "a preset above the grant")
    need(not [x for x in camera.since(t) if x[2] != (0, 0, 0)], "a refused key reached the camera: %r" % camera.since(t))
    ok("a viewer, an input without a camera and a preset above the grant are refused")
    halt(daemon)


def surface():
    """A controller on a pseudo-terminal, which ptz_surface.sh has put where the kernel shows MIDI devices."""
    rows = [("note.1.1", "camera.left.500.2"), ("cc.1.2", "camera.up.500.2"), ("note.1.3", "camera.recall.3.2"), ("note.1.4", "camera.stop.2"), ("note.1.5", "camera.right.1000.2"), ("note.1.6", "camera.go.50")]
    with open(FILE, "w") as f:
        json.dump({"version": 1, "devices": [{"id": "desk", "midi": "FM Desk", "role": "operator"}, {"id": "pad", "midi": "FM Pad", "role": "graphics"}],
                   "buttons": [{"device": "desk", "control": c, "action": a} for c, a in rows] + [{"device": "pad", "control": "note.1.1", "action": "camera.store.50"}]}, f)

    def where(number): return "/dev/snd/midiC%dD0" % number, "/proc/asound/card%d" % number

    def plug(number, name):
        node, card = where(number)
        master, slave = os.openpty(); tty.setraw(slave)
        if os.path.lexists(node): os.remove(node)
        os.symlink(os.ttyname(slave), node)
        os.makedirs(card, exist_ok=True)
        with open(card + "/midi0", "w") as f: f.write(name + "\n\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\n")
        time.sleep(3)
        os.close(slave)
        return master

    def play(*data): os.write(desk, bytes(data))

    desk, pad = plug(7, "FM Desk"), plug(8, "FM Pad")
    daemon = serve("--control-surface", FILE)
    remote("input", "add", 50, "Shot", "virtual:2", role="admin")
    wait("the daemon takes the controller", 15, lambda: (play(0x90, 3, 100, 0x80, 3, 0), time.sleep(0.3), camera.since(START, "recall"))[2])
    wait("ready", 10, ready)
    ok("a button recalls a preset")

    t = time.monotonic(); play(0x90, 6, 100, 0x80, 6, 0); time.sleep(0.5)
    need(not camera.since(t), "a position that nobody kept moved the camera: %r" % camera.since(t))
    os.write(pad, bytes((0x90, 1, 100, 0x80, 1, 0))); time.sleep(2)
    play(0x90, 1, 100); time.sleep(0.6); play(0x80, 1, 0)
    wait("the camera is elsewhere and stands", 3, lambda: camera.since(t, "drive") and not camera.moving())
    wait("ready", 10, ready)
    play(0x90, 6, 100, 0x80, 6, 0)
    wait("a button goes to the position that another button kept", 5, lambda: [x[2] for x in camera.since(t, "place")] == [(700, 150)])
    wait("ready", 10, ready)
    ok("a graphics button keeps a position in a virtual input, and an operator's button returns to it")

    delays = []
    for _ in range(10):
        t = time.monotonic(); play(0x90, 1, 100)
        wait("a button moves the camera", 3, camera.moving); time.sleep(0.9)
        need(camera.moving(), "a held button moved it for less than 0.9 s")
        up = time.monotonic(); play(0x80, 1, 0)
        wait("the release stops it", 3, lambda: not camera.moving())
        runs = camera.runs(t)
        need(len(runs) == 1 and runs[0][2][0][0] < 0, "one move to the left: %r" % runs)
        delays.append(runs[0][1] - up); time.sleep(0.2)
    print("    from the release to the camera: %s ms" % ", ".join("%.0f" % (d * 1000) for d in delays))
    need(max(delays) < RENEW, "a release took %.3f s" % max(delays))
    ok("a held button moves the camera past its lease, and its release stops it before another order")

    t = time.monotonic(); play(0x90, 1, 100, 0xB0, 2, 127); wait("a diagonal", 3, lambda: camera.speed[0] < 0 and camera.speed[1] > 0)
    play(0x80, 1, 0); wait("one axis is left", 3, lambda: camera.speed[0] == 0 and camera.speed[1] > 0)
    play(0xB0, 2, 0); wait("and then none", 3, lambda: not camera.moving())
    ok("two buttons make a diagonal")

    play(0x90, 1, 100); wait("it moves", 3, camera.moving)
    remote("ptz", "stop", 2); t = time.monotonic(); time.sleep(1)
    need(not camera.runs(t), "a held button moved it again after another's stop")
    play(0x80, 1, 0); play(0x90, 1, 100); wait("a new press moves it", 3, camera.moving)
    # The file changes under a held button, whose release then belongs to no press.
    edited = time.monotonic(); remote("surface", "bind", "desk", "button", "note.1.9", "camera.home.2")
    wait("another file stops it", 3, lambda: not camera.moving())
    print("    from the edit to the camera, with the command: %.2f s" % (camera.log[-1][0] - edited))
    t = time.monotonic(); time.sleep(1); need(not camera.runs(t), "a button held under the old file moves it again")
    wait("a press under the new file moves it", 15, lambda: (play(0x80, 1, 0, 0x90, 1, 100), time.sleep(0.5), camera.moving())[2])
    ok("an edited file stops what a button held, and its buttons work again")

    node, card = where(7)
    gone = time.monotonic(); os.close(desk); os.remove(card + "/midi0"); os.remove(node)
    wait("an unplugged controller stops it", 3, lambda: not camera.moving())
    print("    unplugged, and the motor stopped %.2f s later" % (camera.log[-1][0] - gone))
    ok("anyone's stop ends a held button, and an unplugged controller stops its camera")
    halt(daemon)
    need(not camera.moving(), "the camera moves on after the daemon ended")


def x11():
    """System-wide keys of a real X server, while a terminal of another program has the focus."""
    for key, does in (("Primary+F1", "camera left 500 2"), ("Primary+F2", "camera up 500 2")): cli("keymap", KEYS, "set", key, does, "page=system")
    daemon = serve()
    heard = WORK + "/listen.log"

    def listen():
        c = subprocess.Popen([BIN + "/freemix-cli", "keymap", KEYS, "listen", "--control", CONTROL], stdout=open(heard, "wb"), stderr=subprocess.STDOUT, preexec_fn=tie, env=dict(BASE, FREEMIX_CONTROL_TOKEN=TOKENS["operator"], PATH=BIN + ":" + BASE["PATH"]))
        children.append(c)
        wait("the keys are taken: " + open(heard).read(), 15, lambda: "\nready\n" in "\n" + open(heard).read())
        time.sleep(1)
        return c

    def key(way, *names):
        subprocess.run(["xdotool"] + [w for n in names for w in ("key" + way, n)], check=True, env=BASE)

    c = listen()
    for _ in range(3):
        wait("ready", 10, ready)
        t = time.monotonic(); key("down", "ctrl", "F1"); time.sleep(1.5)
        need(camera.moving(), "a held key does not move it: " + open(heard).read())
        up = time.monotonic(); key("up", "F1", "ctrl")
        wait("the release stops it", 3, lambda: not camera.moving())
        runs = camera.runs(t)
        print("    from the release to the camera: %.0f ms" % ((runs[0][1] - up) * 1000))
        need(len(runs) == 1 and runs[0][1] - up < 0.3, "one move, which the keyboard's own repeats do not break: %r" % runs)
    ok("a held system-wide key moves the camera, and its release stops it")

    # The server sends nothing more of the second key once the first went up.
    for _ in range(3):
        wait("ready", 10, ready)
        key("down", "ctrl", "F1", "F2"); wait("a diagonal", 5, lambda: camera.speed[0] < 0 and camera.speed[1] > 0)
        key("up", "F1"); wait("one axis is left", 3, lambda: camera.speed[0] == 0 and camera.speed[1] > 0)
        time.sleep(0.7); need(camera.moving(), "the second key moves it no more")
        up = time.monotonic(); key("up", "F2", "ctrl")
        wait("the second release stops it", 3, lambda: not camera.moving())
        print("    from the second release to the camera: %.0f ms" % ((camera.log[-1][0] - up) * 1000))
    ok("of two held keys the second one's release counts as well")

    for what in ("the helper", "the command"):
        wait("ready", 10, ready)
        key("down", "ctrl", "F1"); wait("it moves", 5, camera.moving); time.sleep(0.6)
        dead = time.monotonic()
        if what == "the helper": need(subprocess.run(["pkill", "-KILL", "-P", str(c.pid), "-f", "freemix-desktop"]).returncode == 0, "there is no helper to kill")
        else: c.kill(); c.wait()
        wait(what + " died, and the camera runs on", 3, lambda: not camera.moving())
        print("    %s died, and the motor stopped %.2f s later" % (what, camera.log[-1][0] - dead))
        key("up", "F1", "ctrl"); time.sleep(1)
        need(not camera.moving(), "it moves again")
        if what == "the helper": time.sleep(3)
    ok("a helper or a command that dies with a key held cannot leave the camera moving")
    halt(daemon)


guard()
subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL, env=BASE)
{"keys": keys, "surface": surface, "x11": x11}[MODE]()
print("PASS ptz_%s" % MODE, flush=True)
stop()
