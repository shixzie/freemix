"""See node_return.sh. The camera of node `cam` is input 3, and its speaker plays output 2."""
import array, copy, json, math, os, signal, subprocess, sys, threading, time, types, urllib.request
from intercom_daemon import Operator, tone
from rtc_lib import Failed

BIN, WORK, OPERATOR, VIEWER, PACAT = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER", "PACAT"))
OPERATOR_HZ, MIC_HZ, LEVEL = 900, 250, 0.25
MOST_MS = 450   # from the end of the operator's block to the monitor of the node's sink
RUNNING = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def until(test, seconds):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.05)
    return test()


def ports(n):
    import random, socket
    held = []
    while len(held) < n:
        s = socket.socket()
        try:
            s.bind(("127.0.0.1", random.randrange(20000, 30000)))
        except OSError:
            continue
        held.append(s)
    return [s.getsockname()[1] for s in held]


def start(name, words, env=None):
    log = open("%s/%s.log" % (WORK, name), "wb")
    p = subprocess.Popen(list(map(str, words)), stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    p.path = log.name
    RUNNING.append(p)
    return p


def text(p):
    with open(p.path, errors="replace") as f:
        return f.read()


def stop(p, name):
    p.send_signal(signal.SIGTERM)
    try:
        code = p.wait(30)
    except subprocess.TimeoutExpired:
        code = None
    RUNNING.remove(p)
    check("%s ends cleanly" % name, code == 0, "exit %s %s" % (code, "" if code == 0 else text(p)[-600:]))


def pure(x):
    """The amplitude of the operator's tone in a piece of whole periods."""
    s, c = (sum(v * f(2 * math.pi * OPERATOR_HZ * i / 48000) for i, v in enumerate(x)) for f in (math.sin, math.cos))
    return 2 * math.hypot(s, c) / len(x)


class Ear(threading.Thread):
    """The monitor of one sink, each piece with the time it was read."""
    def __init__(self, sink):
        super().__init__(daemon=True)
        self.p = subprocess.Popen(["parec", "--raw", "--format=float32le", "--rate=48000", "--channels=2", "--latency-msec=10", "--device=%s.monitor" % sink], stdout=subprocess.PIPE)
        RUNNING.append(self.p)
        self.got, self.lock = [], threading.Lock()
        self.start()

    def run(self):
        while True:
            b = self.p.stdout.read(480 * 8)
            if len(b) < 480 * 8:
                return
            with self.lock:
                self.got.append((time.time(), array.array("f", b)[0::2]))
                del self.got[:-3000]

    def last(self, blocks=50):
        with self.lock:
            return [v for _, a in self.got[-blocks:] for v in a]

    def first(self, since):
        """When the operator's tone was first there, in the clock of Operator.first."""
        with self.lock:
            rows = [(t, a) for t, a in self.got if t >= since]
        return next((t - 0.01 for t, a in rows if max(map(abs, a)) > LEVEL / 4), None)


def microphone(row, node, media, heard):
    """The camera is on air. Its microphone comes after it, is unplugged and is plugged in again, and the camera is opened once."""
    def told(word):
        with open(WORK + "/talker.mic.new", "w") as f:
            f.write(word)
        os.replace(WORK + "/talker.mic.new", WORK + "/talker.mic")
    camera = lambda: next(iter(row().get("inputs", [])), {})
    status = lambda: next((i for i in media().get("inputs", []) if i["input"] == 3), {})
    until(lambda: not camera().get("live"), 10)
    opens = camera()["opens"]
    told("late 6")
    began = time.monotonic()
    n = node("--speaker", "pulse:fm_speaker", "--speaker-player", PACAT)
    good = until(lambda: camera().get("live") and camera().get("without_sound") and status().get("without_sound"), 20)
    check("a camera whose microphone is late is live without it, and the studio says so", good, "%.1f s after the start; %s" % (time.monotonic() - began, json.dumps([camera(), status().get("state")])))
    slowest = [0.0]
    def through(name, good):
        """Until `good`, with a new picture at least every second."""
        end, last, seen = time.monotonic() + 20, camera()["pictures"], time.monotonic()
        while time.monotonic() < end:
            now = camera()
            if now["pictures"] != last:
                last, seen = now["pictures"], time.monotonic()
            slowest[0] = max(slowest[0], time.monotonic() - seen)
            if good(now):
                break
            time.sleep(0.05)
        check(name, good(now) and now["live"] and now["opens"] == opens + 1, json.dumps(now) + ("" if good(now) else text(n)[-600:]))
    sound = camera()["sounds"]
    through("the late microphone joins the running camera", lambda c: not c["without_sound"] and c["sounds"] > sound + 50)
    heard("and is heard in Program", False, True)
    told("gone")
    through("unplugged, the camera goes on and the studio says that it is without its microphone", lambda c: c["without_sound"])
    heard("and Program is silent", False)
    told("back")
    sound = camera()["sounds"]
    through("plugged in again, it joins again", lambda c: not c["without_sound"] and c["sounds"] > sound + 50)
    heard("and is heard again", False, True)
    check("the camera on Program was opened once and its pictures never stopped", camera()["opens"] == opens + 1 and slowest[0] < 1, "%.2f s without a new picture at most" % slowest[0])
    stop(n, "the node")


def one(turn):
    http, control, relay = ports(3)
    path, studio, keys = ("%s/%s%d" % (WORK, name, turn) for name in ("show", "studio", "node"))
    path += ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    with open(path + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    for row in p["inputs"]:
        if row["id"]["value"] == 1:
            row["kind"] = "Color"   # silent
        if row["id"]["value"] == 3:
            row["kind"] = {"Device": {"stable_key": "relay:cam:av:video:uid:Talker-1", "capture": {"width": 320, "height": 180, "frame_rate": {"num": 30, "den": 1}, "audio_device": "relay"}}}
    p["main_mix"] = {"desired_program": {"value": 3}, "desired_preview": {"value": 2}}   # the camera is on air, with its microphone
    p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
    if 2 not in [o["id"]["value"] for o in p["outputs"]]:
        p["outputs"].append(dict(copy.deepcopy(p["outputs"][0]), id={"value": 2}, name="Return"))
    with open(path + "/project.json", "w") as f:
        json.dump(whole, f)
    run = lambda *w: subprocess.run(list(map(str, w)), check=True, capture_output=True, text=True).stdout.strip()
    code = run(BIN + "/freemixd", "relay", "code", "--dir", studio)
    mine = run(BIN + "/freemix-capture-node", "relay-code", "--key-dir", keys)
    run(BIN + "/freemixd", "relay", "approve", "--dir", studio, "--node-id", "cam", "--code", mine, "--sources", "camera")
    def grant(**more):
        name = "%s/relay%d%s.json" % (WORK, turn, "".join(more))
        with open(name, "w") as f:
            json.dump({"version": 1, "port": relay, "sealed": studio, "returns": [dict({"node": "cam", "output": 2}, **more)]}, f)
        return name

    env = dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER)
    serve = lambda name, relay_file: start("%s%d" % (name, turn), [BIN + "/freemixd", "serve", path, "--port", http, "--native-media", "--allow-capture", 3, "--capture-relay", relay_file,
                                                                  "--talk-desk", "--control-listen", "127.0.0.1:%d" % control], env)
    d = serve("daemon", grant())

    def media():
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % http, headers={"Authorization": "Bearer " + VIEWER})
        try:
            with urllib.request.urlopen(q, timeout=5) as r:
                return json.loads(r.read())
        except OSError:
            return {}

    def cli(*words):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % control, *map(str, words)], env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR),
                           capture_output=True, text=True, timeout=30)
        if r.returncode:
            check("freemix-cli " + " ".join(map(str, words)), False, (r.stdout + r.stderr).strip())

    check("the daemon starts", until(lambda: d.poll() is not None or media(), 60) and d.poll() is None, "" if d.poll() is None else text(d)[-600:])
    node = lambda *more: start("node%d" % turn, [BIN + "/freemix-capture-node", "relay", "--studio", "127.0.0.1:%d" % relay, "--studio-code", code, "--key-dir", keys, "--node-id", "cam",
                                                 "--camera-helper", WORK + "/talker", "--camera", "av:video:uid:Talker-1", "--microphone", "av:audio:uid:Mic-1", *more])
    n = node("--speaker", "pulse:fm_speaker", "--speaker-player", PACAT)
    row = lambda: (media().get("relay") or {})
    check("the node is sealed, its camera and microphone arrive, and it hears output 2",
          until(lambda: row().get("sealed") == 1 and any(i["pictures"] > 20 and i["sounds"] > 20 for i in row().get("inputs", [])) and any(r["hears"] and r["blocks"] > 20 for r in row().get("returns", [])), 40),
          json.dumps([row().get("inputs"), row().get("returns")]) + text(n)[-300:])
    ear, other = Ear("fm_speaker"), Ear("fm_other")

    def heard(name, operator, mic=False):
        time.sleep(2)
        x = ear.last()
        at = {hz: round(tone(x, hz), 4) for hz in (OPERATOR_HZ, MIC_HZ)} if len(x) == 24000 else {}
        good = at and (operator or at[OPERATOR_HZ] < 0.001) and (at[MIC_HZ] > 0.1 if mic else at[MIC_HZ] < 0.001)
        if good and operator:
            # The node follows the clock of its speaker, so the phase moves: the level is taken of each 10 ms.
            each = [pure(x[i:i + 480]) for i in range(0, len(x), 480)]
            del at[OPERATOR_HZ]
            at["10 ms pieces off the level"] = sum(abs(v - LEVEL) > 0.0125 for v in each)
            good = at["10 ms pieces off the level"] == 0
        check(name, good, at)

    # Nothing below names a listener: this is what a node gets by default.
    heard("the camera is on air with its microphone: its own speaker leaves that out of Program", False)
    cli("intercom", "set", 1, "name=To the camera", "output=2")
    heard("nobody talks on the channel: the speaker is silent", False)
    desk = Operator(types.SimpleNamespace(control=control, keys={"OPERATOR": OPERATOR}))
    desk.start()
    delays = []
    for i in range(5):
        desk.talk(1, True)
        time.sleep(0.4)
        desk.first, desk.level = None, LEVEL
        began = until(lambda: desk.first, 5)
        first = until(lambda: ear.first(began), 5)
        check("the operator is heard on the node", first, "" if first else "%s%s" % (desk.why + "; " if desk.why else "", desk.lateness()))
        delays.append((first - began) * 1000)
        if i == 4:
            heard("the operator talks: the node's speaker plays it", True)
        desk.level = 0.0
        time.sleep(0.6)
        desk.talk(1, False)
        time.sleep(0.4)
    check("from the operator's microphone to the node's speaker", max(delays) <= MOST_MS, "%s ms, %d allowed; %s" % (" ".join("%.0f" % v for v in delays), MOST_MS, desk.lateness()))
    cli("intercom", "talk", 1, 3)
    heard("the camera's own microphone talks on the channel: its speaker stays silent", False)
    cli("intercom", "end", 1, 3)
    cli("intercom", "remove", 1)
    check("the channel is gone, and the node hears output 2 again", until(lambda: row()["returns"][0]["hears"] and "fault" not in row()["returns"][0], 3), row()["returns"][0])
    heard("that is Program, still without its own microphone", False)
    check("nothing played on the default device", max(map(abs, other.last(3000)), default=1.0) < 0.0001)
    check("the operator's session had no fault", desk.why is None, "%s%s; %s" % (desk.why + "; " if desk.why else "", desk.lateness(), row()["returns"][0]))

    stop(n, "the node")
    check("the studio sees that nobody hears", until(lambda: not row()["returns"][0]["hears"], 10))
    n = node()
    check("a node without --speaker sends its camera and is sent no sound", until(lambda: any(i["live"] for i in row().get("inputs", [])), 30) and not row()["returns"][0]["hears"], text(n)[-200:])
    desk.on = False
    desk.join(3)
    stop(n, "the node")
    stop(d, "the daemon")
    # The same show and the same node, and one word more in the relay's file. It
    # also shows that the microphone was there to be heard all the time.
    d = serve("asked", grant(hear_self=True))
    check("the daemon starts again", until(lambda: d.poll() is not None or media(), 60) and d.poll() is None, "" if d.poll() is None else text(d)[-600:])
    n = node("--speaker", "pulse:fm_speaker", "--speaker-player", PACAT)
    check("the studio says that this node hears itself", until(lambda: any(r.get("hears_self") and r["blocks"] > 20 for r in row().get("returns", [])), 40), json.dumps(row().get("returns")))
    heard("asked for with hear_self, the node hears its own microphone in Program", False, True)
    stop(n, "the node")
    microphone(row, node, media, heard)
    stop(d, "the daemon")
    for e in (ear, other):
        e.p.kill()
        e.p.wait()
        RUNNING.remove(e.p)


try:
    for turn in range(int(os.environ.get("FM_RUNS", "3"))):
        print("--- run %d" % (turn + 1), flush=True)
        one(turn)
except Failed as e:
    check("the operator's session", False, e)
finally:
    for p in RUNNING:
        p.kill()
