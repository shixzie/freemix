"""See uvc_ptz.sh. Usage: uvc_ptz.py BIN WORK PORT CONTROL"""
import ctypes, fcntl, glob, json, os, re, secrets, signal, struct, subprocess, sys, time, traceback, urllib.error, urllib.request

BIN, WORK, PORT, CONTROL = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4]
HERE = os.path.dirname(os.path.abspath(__file__))
BUNDLE, LOG, USB = WORK + "/show.freemix", WORK + "/daemon.log", WORK + "/usb"
TOKEN, ADMIN = secrets.token_hex(32), secrets.token_hex(32)
STEP = 3600   # one degree in the camera's seconds of arc, and one unit of the daemon
CONTROLS = {"pan": 0x9A0908, "tilt": 0x9A0909, "zoom": 0x9A090D, "focus": 0x9A090A, "autofocus": 0x9A090C}
children = []
LIBC = ctypes.CDLL(None)
# Tokens and notes of these runs stay in the scratch directory.
HOME = dict(HOME=WORK, XDG_STATE_HOME=WORK + "/state")


def stop():
    for c in children[::-1]:
        if c.poll() is None:
            c.terminate()
            try: c.wait(15)
            except subprocess.TimeoutExpired: c.kill(); c.wait()


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    for name in (LOG, USB + "/orders", WORK + "/usb.log"):
        if os.path.exists(name): print("--- %s\n%s" % (name, "".join(open(name, errors="replace").readlines()[-20:])), file=sys.stderr)
    stop(); os._exit(1)


def ok(text): print("PASS " + text, flush=True)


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


def nodes(): return {n: open(n + "/name").read().strip() for n in glob.glob("/sys/class/video4linux/video*") if os.path.exists(n + "/name")}


def capture(node):
    """The node of the pictures; the other one of the camera carries metadata."""
    body = bytearray(104)
    fd = os.open(node, os.O_RDWR | os.O_NONBLOCK)
    try: fcntl.ioctl(fd, 0x80685600, body)
    finally: os.close(fd)
    return struct.unpack_from("<I", body, 88)[0] & 1


def plug(kind, **asleep):
    """`asleep`: what motor.json says from the first moment."""
    before = set(nodes())
    os.makedirs(USB, exist_ok=True)
    for name in ("a.yuyv", "b.jpg"): open(USB + "/" + name, "wb").write(bytes(320 * 180 * 2))
    for name in ("orders", "refused", "motor.json", "motors"):
        if os.path.exists(USB + "/" + name): os.unlink(USB + "/" + name)
    if asleep: tune(**asleep)
    c = subprocess.Popen(["/usr/bin/python3", "-I", HERE + "/uvc_usbip.py", USB, kind], stdout=open(WORK + "/usb.log", "ab"), stderr=subprocess.STDOUT)
    children.append(c)
    end = time.monotonic() + 30
    while True:
        for n in sorted(set(nodes()) - before):
            path = "/dev/" + os.path.basename(n)
            if os.path.exists(path) and capture(path): return c, path
        if time.monotonic() > end or c.poll() is not None: fail("uvcvideo did not take the software camera")
        time.sleep(0.2)


def unplug(c):
    c.terminate(); c.wait(15); time.sleep(0.5)


def tune(**values):
    open(USB + "/motor.new", "w").write(json.dumps(values)); os.replace(USB + "/motor.new", USB + "/motor.json")


def truth():
    time.sleep(0.12)
    return tuple(json.load(open(USB + "/motors"))["0d"])


def orders(name="orders"): return [json.loads(x) for x in open(USB + "/" + name)] if os.path.exists(USB + "/" + name) else []


def flags(node, names=tuple(CONTROLS)):
    out = {}
    fd = os.open(node, os.O_RDWR | os.O_NONBLOCK)
    for name in names:
        body = bytearray(68); struct.pack_into("<I", body, 0, CONTROLS[name]); fcntl.ioctl(fd, 0xC0445624, body)
        out[name] = struct.unpack_from("<I", body, 56)[0]
    os.close(fd)
    return out


def http(path):
    r = urllib.request.Request("http://127.0.0.1:%d%s" % (PORT, path), headers={"Authorization": "Bearer " + TOKEN})
    try:
        with urllib.request.urlopen(r, timeout=5) as a: return a.status
    except urllib.error.HTTPError as e: return e.code
    except OSError: return 0


def serve(node):
    d = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--port", str(PORT), "--control-listen", CONTROL, "--native-media", "--allow-capture", "1", "--ptz-uvc", "1=" + node],
                         stdout=open(LOG, "ab"), stderr=subprocess.STDOUT, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=TOKEN, FREEMIX_ADMIN_TOKEN=ADMIN, **HOME, LD_PRELOAD=WORK + "/bus.so"), preexec_fn=tie)
    children.append(d)
    end = time.monotonic() + 90
    while http("/api/status") != 200:
        if d.poll() is not None: fail("the daemon ended with %d" % d.returncode)
        if time.monotonic() > end: fail("the daemon is not ready")
        time.sleep(0.2)
    return d


def halt(d, code):
    d.send_signal(signal.SIGTERM)
    try: need(d.wait(30) == code, "the daemon ended with %d and not with %d" % (d.returncode, code))
    except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")


def ptz(*words, bad=False):
    r = subprocess.run([BIN + "/freemix-cli", "remote", CONTROL, "ptz", *map(str, words)], capture_output=True, text=True, timeout=90, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN, **HOME))
    if not bad: need(r.returncode == 0, "ptz %s: %d %s%s; %s" % (" ".join(map(str, words)), r.returncode, r.stdout, r.stderr, line()))
    return r


def line():
    r = subprocess.run([BIN + "/freemix-cli", "remote", CONTROL, "ptz", "status"], capture_output=True, text=True, timeout=30, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN, **HOME))
    return next((x for x in r.stdout.splitlines() if x.startswith("ptz input 1 ")), r.stdout + r.stderr)


def place(text):
    got = re.search(r"pan=(-?\d+) tilt=(-?\d+)", text)
    return tuple(map(int, got.groups())) if got else None


def rest(seconds, text):
    """Waits until the daemon says that nothing moves the camera any more, and tells its place."""
    end = time.monotonic() + seconds
    while True:
        now = line()
        if (" ready resting" in now or " ready settled" in now) and place(now): return place(now)
        if " lost" in now or time.monotonic() > end: fail("%s: %s" % (text, now))
        time.sleep(0.05)


def key(*words, token=None, code=0):
    """Presses keys of this console's file in one call."""
    r = subprocess.run([BIN + "/freemix-cli", "keymap", WORK + "/keymap.json", "press", "--control", CONTROL, *words], capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=token or TOKEN, **HOME))
    need((r.returncode != 0) == bool(code), "keys %s: %d %s%s" % (" ".join(words), r.returncode, r.stdout, r.stderr))
    return r.stdout + r.stderr


def close(got, wanted, room): return all(abs(a - b) <= room for a, b in zip(got, wanted))


guard()
subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL, env=dict(os.environ, **HOME))
whole = json.load(open(BUNDLE + "/project.json")); show = whole["project"]
show["inputs"][0]["kind"] = {"Device": {"stable_key": "v4l2:usb-vhci-hcd.0-1#Software Camera", "capture": {"width": 320, "height": 180, "frame_rate": {"num": 15, "den": 1}}}}
json.dump(whole, open(BUNDLE + "/project.json", "w"))

for kind in ("cached", "live"):
    camera, node = plug(kind)
    seen = flags(node)
    print("   %s camera at %s, the driver's flags: %s" % (kind, node, {k: hex(v) for k, v in seen.items()}))
    need(all(v & 0x80 == 0 for v in seen.values()), "this kernel sets VOLATILE")
    daemon = serve(node)
    need(rest(15, "the camera is taken") == (0, 0) and not orders(), "it starts at rest and is sent nowhere: %r" % orders())
    ok("%s: the daemon takes a camera of uvcvideo, whose controls never say VOLATILE" % kind)

    ptz("nudge", 1, 1000, 1000)
    at = rest(10, "a diagonal ends"); true = truth()
    print("    a diagonal nudge of 300 ms: the daemon says %r, the motors stand at %r" % (at, true))
    need(true[0] >= STEP - 60 and true[1] >= STEP - 60, "one axis of the diagonal did not move")
    need(close(true, [x * STEP for x in at], STEP), "the motors are elsewhere")
    ok("%s: a diagonal moves both axes" % kind)

    # 2.5 degrees a second: the push ends before the motors have made its first degree. Judged by the order, not by the time.
    tune(speed=9000); n = len(orders()); before = truth(); ptz("nudge", 1, -1000, -1000)
    rest(20, "a diagonal of slow motors ends"); true = truth(); tune()
    first = (orders()[n:] or [{"to": [None, None]}])[0]["to"]
    print("    the same with slow motors, back: the motors went from %r to %r, the first order was %r" % (before, true, first))
    need(first == [at[0] * STEP - STEP, at[1] * STEP - STEP], "the first order of the diagonal has one axis only: %r" % orders()[n:])
    need(true[0] < before[0] and true[1] < before[1], "one axis of slow motors did not move: %r %r" % (before, true))
    ok("%s: a short diagonal moves both axes of slow motors, with one order" % kind)

    ptz("goto", 1, 6, -4)
    at = rest(20, "a place is reached"); true = truth()
    need(at == (6, -4) and close(true, (6 * STEP, -4 * STEP), STEP / 2), "goto 6 -4: %r, motors at %r" % (at, true))
    ok("%s: a place is reached within half a degree" % kind)
    # Only the camera whose readings follow its motors may be called at rest.
    said = line()
    need((" ready resting" if kind == "live" else " ready settled") in said, said)
    ok("%s: the daemon says %s" % (kind, "that it rests" if kind == "live" else "only that every order was sent"))

    ptz("goto", 1, 90, 0); time.sleep(0.5)
    need(ptz("stop", 1).returncode == 0, "stop")
    first = truth(); time.sleep(0.6); second = truth()
    need(first == second and first[0] < 60 * STEP, "after the stop the motors went from %r to %r" % (first, second))
    ok("%s: a confirmed stop is a stop of the motors" % kind)

    # A key of a console, held for longer than a push lasts by itself.
    for name, does in (("F1", "camera left 1000 1"), ("F2", "camera home 1"), ("F3", "camera recall 1 1"), ("F5", "camera store id:50"), ("F6", "camera go id:50")):
        subprocess.run([BIN + "/freemix-cli", "keymap", WORK + "/keymap.json", "set", name, does], check=True, stdout=subprocess.DEVNULL, env=dict(os.environ, **HOME))
    rest(30, "before the key"); before = truth(); n = len(orders())
    key("F1", "hold=1200")
    first = truth(); time.sleep(0.6); second = truth()
    print("    a key held for 1.2 s: the motors went from %r to %r in %d orders" % (before, first, len(orders()) - n))
    need(first[0] < before[0] - 5 * STEP and first == second, "after the key went up the motors went from %r to %r" % (first, second))
    ok("%s: a held key moves the camera past its lease, and its release stops the motors" % kind)

    rest(30, "before the refusals"); n = len(orders())
    for name, words in (("F2", "no home position"), ("F3", "no presets")):
        said = key(name, code=1); need(words in said, "%s: %s" % (name, said))
    need(len(orders()) == n, "a refused key moved the camera: %r" % orders()[n:])
    if kind == "cached":
        r = subprocess.run([BIN + "/freemix-cli", "remote", CONTROL, "input", "add", "50", "Shot", "virtual:1"], capture_output=True, text=True, timeout=60, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=ADMIN, **HOME))
        need(r.returncode == 0, "a virtual input: " + r.stdout + r.stderr)
    ptz("goto", 1, 20, 0); rest(30, "the place to keep"); key("F5", token=ADMIN)
    ptz("goto", 1, -20, 0); rest(30, "far from it"); before = truth()
    # Both keys in one call: on its way to the kept place, the camera is taken over by a held arrow.
    key("F6", "F1", "hold=1500"); first = truth(); time.sleep(0.6); second = truth()
    print("    an arrow during the way to a kept place: the motors went from %r to %r" % (before, first))
    need(first[0] < before[0] and first == second, "the arrow did not take over: %r %r %r" % (before, first, second))
    key("F6"); at = rest(30, "the kept place"); need(close(at, (20, 0), 1), "the kept place is (20, 0) and not %r" % (at,))
    ok("%s: a held key takes the camera over from this console's own way, and a kept place is reached" % kind)

    # Half the speed that the daemon assumes of a camera that repeats its orders.
    tune(speed=18000); ptz("goto", 1, -6, 2)
    at = rest(30, "a slow motor"); true = truth(); tune()
    print("    slow motors: the daemon says %r, they stand at %r" % (at, true))
    need(at == (-6, 2) and close(true, (-6 * STEP, 2 * STEP), STEP / 2), "the daemon did not wait for slow motors")
    ok("%s: nothing is called finished while a slow motor travels" % kind)

    # Five readings and the input check take longer than one turn of 40 ms. A cached reading never reaches the camera.
    tune(answer_ms=15); ptz("nudge", 1, -1000, 0); time.sleep(0.8); tune()
    rest(10, "after slow answers")
    before = truth(); ptz("nudge", 1, -1000, 0); rest(10, "after slow answers"); after = truth()
    need(after[0] < before[0], "it moves no more after slow answers: %r %r" % (before, after))
    ok("%s: slow answers do not lose the camera" % kind)

    # The motors rest a quarter of a degree short of every place.
    tune(short=900); ptz("goto", 1, 3, 3)
    at = rest(30, "motors that rest beside the place"); true = truth()
    print("    motors that rest short: the daemon says %r, they stand at %r" % (at, true))
    need(close(at, (3, 3), 1) and close(true, (3 * STEP, 3 * STEP), STEP), "goto 3 3")
    n = len(orders()); time.sleep(1.5)
    need(len(orders()) == n, "it is sent there again and again")
    tune()
    ok("%s: motors that rest between two steps have arrived" % kind)

    # Standby. The camera stalls every order, two axes and then one, and names its state: "wrong state" or "power". It wakes after some
    # orders, well before the 50 turns after which the daemon gives it up. The reason stays set until the last question is answered.
    reason = {"cached": 2, "live": 3}[kind]
    for x, y in ((-3, 5), (-3, -2)):
        n, m = len(orders()), len(orders("refused"))
        tune(asleep=True, reason=reason); ptz("goto", 1, x, y)
        end = time.monotonic() + 10
        while len(orders("refused")) < m + 3:
            if time.monotonic() > end: fail("a sleeping camera is not asked again: " + line())
            time.sleep(0.02)
        slept = orders()[n:]; tune(reason=reason)
        at = rest(30, "a camera that woke up"); true = truth(); tune()
        print("    standby (reason %d): %d orders refused, then the daemon says %r, the motors stand at %r" % (reason, len(orders("refused")) - m, at, true))
        need(not slept, "a sleeping camera got an order: %r" % slept)
        need(at == (x, y) and close(true, (x * STEP, y * STEP), STEP / 2), "goto %d %d after standby" % (x, y))
    ok("%s: a camera in standby is asked again, and moves when it wakes" % kind)

    # Longer than the daemon waits. The order ends and says why, the next one is taken and ends as well, and the camera is kept.
    n = len(orders()); tune(asleep=True, reason=reason)
    for turn in (1, 2):
        m = len(orders("refused")); ptz("goto", 1, -6, -6); end = time.monotonic() + 30
        need(ptz("goto", 1, 9, 9, bad=True).returncode != 0, "a second order waits behind the first")
        while len(orders("refused")) < m + 50 or " moving" in line():
            if time.monotonic() > end or " lost" in line(): fail("an order to a sleeping camera does not end: " + line())
            time.sleep(0.05)
        need("last=uvc_not_ready" in line(), "nothing says why the order ended: " + line())
        rest(10, "after an order that was given up")
        print("    standby for longer than the limit: %d orders refused, then %s" % (len(orders("refused")) - m, line()))
    need(len(orders()) == n, "a sleeping camera got an order: %r" % orders()[n:])
    tune(reason=reason); ptz("goto", 1, -6, -6)
    at = rest(30, "a camera that woke up late"); true = truth(); tune()
    need(at == (-6, -6) and close(true, (-6 * STEP, -6 * STEP), STEP / 2) and "last=" not in line(), "the next order: %r, motors at %r, %s" % (at, true, line()))
    ok("%s: a camera that sleeps on loses its orders one by one and is never lost itself" % kind)

    # Only the questions of a `live` camera reach it: of the other kind the kernel repeats the last order.
    if kind == "live":
        tune(deaf=True, reason=2); end = time.monotonic() + 15
        while "last=uvc_not_ready" not in line():
            if time.monotonic() > end: fail("nothing says that the camera tells no place: " + line())
            time.sleep(0.05)
        time.sleep(2); n = len(orders()); said = ptz("goto", 1, 1, 1, bad=True)
        need(" lost" not in line() and " pan=" not in line(), "the old place is still shown, or the camera is lost: " + line())
        need(said.returncode != 0 and "privacy or standby" in said.stdout + said.stderr and len(orders()) == n, "an order without a place: %s%s" % (said.stdout, said.stderr))
        tune(reason=2); at = rest(15, "a camera that tells its place again"); tune()
        need(at == (-6, -6) and "last=" not in line(), "the place after standby: %r, %s" % (at, line()))
        ok("%s: a camera that tells no place is kept without one, and takes no order until it does" % kind)

    # A camera that stalls every order for two axes. It is asked once, and then each axis by itself. The kernel says EPIPE when the
    # camera gives no reason, and EIO (EINVAL up to Linux 5.15) for the reason 7, "invalid request".
    reason = {"cached": None, "live": 7}[kind]
    m = len(orders("refused")); tune(apart=True, reason=reason); ptz("goto", 1, 7, 8)
    at = rest(30, "one axis after the other"); true = truth(); tune()
    print("    a camera that takes one axis at a time (reason %s): %d refused, the daemon says %r, the motors stand at %r" % (reason, len(orders("refused")) - m, at, true))
    need(at == (7, 8) and close(true, (7 * STEP, 8 * STEP), STEP / 2), "goto 7 8, one axis at a time")
    need(len(orders("refused")) == m + 1, "it was asked again: %r" % orders("refused")[m:])
    ok("%s: a camera that refuses pan and tilt together is asked once, and reaches its place" % kind)

    # The place was reached and nothing moves any more.
    halt(daemon, 0)
    ok("%s: the daemon ends with 0 when its camera has come to rest" % kind)
    daemon = serve(node); rest(15, "the camera is taken again")

    ptz("goto", 1, -60, 0); time.sleep(0.3); unplug(camera)
    end = time.monotonic() + 10
    while " lost" not in line():
        if time.monotonic() > end: fail("an unplugged camera is not reported: " + line())
        time.sleep(0.1)
    need("last=uvc_outcome_unknown" in line(), line())
    camera, again = plug(kind); time.sleep(2)
    need(" lost" in line() and not orders() and ptz("nudge", 1, 1000, 0, bad=True).returncode != 0, "a camera plugged in again was moved: %s %r" % (line(), orders()))
    ok("%s: an unplugged camera is lost, and one plugged in again gets no order" % kind)
    # Nobody can say whether a camera that was unplugged on its way has stopped.
    halt(daemon, 1)
    need("PTZ stop unconfirmed" in open(LOG, errors="replace").read(), "the daemon does not say that a stop is unconfirmed")
    os.truncate(LOG, 0); unplug(camera)
    ok("%s: the daemon ends with 1, because an unplugged camera never confirmed its stop" % kind)

    # Asleep since it was plugged in: every question for a place or a range is stalled. The daemon keeps it, asks again every second and
    # opens it when it wakes. The kernel has not been given a reason to mark a control as disabled.
    reason = {"cached": 2, "live": 3}[kind]; dark = [0x81, 0x82, 0x83, 0x84, 0x87]

    def sleeps():
        end = time.monotonic() + 15
        while "last=uvc_not_ready" not in line():
            if time.monotonic() > end or " lost" in line(): fail("nothing says that the camera is asleep: " + line())
            time.sleep(0.05)

    camera, node = plug(kind, dark=dark, reason=reason)
    daemon = serve(node); sleeps(); halt(daemon, 0)
    ok("%s: the daemon ends with 0 while a camera sleeps that it never moved" % kind)
    os.truncate(LOG, 0); daemon = serve(node); sleeps(); time.sleep(2.5); said = ptz("goto", 1, 1, 0, bad=True)
    need(" lost" not in line() and said.returncode != 0 and "privacy or standby" in said.stdout + said.stderr, "a sleeping camera: %s; %s%s" % (line(), said.stdout, said.stderr))
    tune(reason=reason); at = rest(15, "a camera that woke up for the first time")
    need(at == (0, 0) and not orders() and "last=" not in line(), "it woke up: %r, %r, %s" % (at, orders(), line()))
    ptz("goto", 1, 1, 0); at = rest(30, "its first order"); tune()
    print("    asleep since it was plugged in (reason %d): then the daemon says %r after %r" % (reason, at, orders()))
    need(at == (1, 0) and [o["to"] for o in orders()] == [[STEP, 0]], "its first order was not carried out once: %r" % orders())
    need(open(LOG, errors="replace").read().count("is not ready (privacy or standby)") == 1, "the log does not say once that it slept")
    seen = flags(node); need(all(v & 1 == 0 for v in seen.values()), "the kernel marks a control as disabled: %r" % seen)
    halt(daemon, 0); unplug(camera)
    ok("%s: a camera that slept when the daemon came is opened when it wakes, and its first order is carried out once" % kind)

    # Another program asks for the range of pan and tilt meanwhile. Since Linux 6.15 the kernel then marks both as disabled for good.
    os.truncate(LOG, 0); camera, node = plug(kind, dark=dark, reason=reason)
    try: marked = all(v & 1 for v in flags(node, ("pan", "tilt")).values())
    except OSError: marked = False
    # Without a reason it is waited for as well, but only for 30 seconds.
    daemon = serve(node); sleeps(); tune(dark=dark); time.sleep(3); need("last=uvc_not_ready" in line() and " lost" not in line(), "asleep without a reason: " + line())
    tune(); rest(15, "a camera whose controls are marked"); ptz("goto", 1, 2, 1)
    at = rest(30, "it moves"); true = truth(); said = open(LOG, errors="replace").read().count("the kernel has marked controls")
    print("    this kernel %s; the daemon says %r, the motors stand at %r" % ("has marked pan and tilt as disabled" if marked else "marks nothing", at, true))
    need(at == (2, 1) and close(true, (2 * STEP, STEP), STEP / 2) and said == marked, "a marked camera: %r, %r, %d lines in the log" % (at, true, said))
    halt(daemon, 0); os.truncate(LOG, 0); unplug(camera)
    ok("%s: a camera whose controls the kernel marks as disabled moves all the same, and one that sleeps without a reason is waited for" % kind)
print("PASS uvc_ptz", flush=True)
stop()
