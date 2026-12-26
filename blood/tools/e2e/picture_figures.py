"""The runs behind picture_figures.sh: one show that is drawn in time or nearly, and one that cannot be.

Whether pictures are in time is asked in three ways: `freemix-cli remote ADDRESS stats --json`, the control room's page
state in a signed-in session, and a program that an agent gives to `execute`. The daemon measures once a second, so an
order of questions is judged only when the command line says the same before and after the other two."""
import http.client, json, os, re, secrets, signal, socket, subprocess, sys, threading, time, urllib.parse

BIN, WORK = sys.argv[1], sys.argv[2]
ENV = {k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}
ENV.update(HOME=WORK, FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32), FREEMIX_VIEWER_TOKEN=secrets.token_hex(32))
ENV["FREEMIX_CONTROL_TOKEN"] = ENV["FREEMIX_OPERATOR_TOKEN"]
AGREED, ROUNDS = 5, 60


def fail(why):
    print("FAIL " + why, flush=True)
    sys.exit(1)


def ports(n):
    held = [socket.socket() for _ in range(n)]
    for s in held:
        s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def project(folder, size, fps, blurs):
    """One moving clip in a scene that is blurred `blurs` times: as many full-size layers as that takes at eight each."""
    bundle = folder + "/show.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle, "--name", "Figures"], check=True, stdout=subprocess.DEVNULL, env=ENV)
    os.makedirs(bundle + "/assets", exist_ok=True)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d:d=4" % (*size, fps), "-c:v", "libx264", "-preset", "ultrafast",
                    "-pix_fmt", "yuv420p", bundle + "/assets/a.mp4"], check=True)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p, rate = whole["project"], {"num": fps, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": size[0], "height": size[1]}, rate=rate)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]

    def add(number, name, kind):
        p["inputs"].append(dict(json.loads(json.dumps(row)), id={"value": number}, name=name, kind=kind))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": number}))

    add(10, "Clip", {"Media": {"asset_uri": "asset://a.mp4", "playback": {"end_action": "Loop"}}})
    blur = {"name": "blur", "parameters": [12]}
    p["scenes"].append({"id": {"value": 2}, "name": "Scene 2", "layers": [
        {"id": {"value": n + 1}, "name": "Layer %d" % (n + 1), "source": {"Input": {"id": {"value": 10}}}, "enabled": True, "z_order": n, "effects": [blur] * min(8, blurs - 8 * n), "opacity": 200 if n else 255,
         "geometry": {"translation_x": 0, "translation_y": 0, "width": size[0], "height": size[1]}} for n in range(max(1, (blurs + 7) // 8))]})
    add(30, "Scene 2", {"Scene": {"scene_id": {"value": 2}, "audio_source": None}})
    p["main_mix"] = {"desired_program": {"value": 30}, "desired_preview": {"value": 10}}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Browser:
    """Signs in with the form of the page, as a browser does, and keeps its cookies."""

    def __init__(self, port):
        self.port, self.jar = port, {}
        code, content = self.ask("GET", "/room?lang=en")
        page = content.decode()
        found = re.search(r"name='csrf' value='([^']*)'", page)
        if not found:
            fail("the control room shows no form to sign in (HTTP %d)" % code)
        code, _ = self.ask("POST", "/login", urllib.parse.urlencode({"csrf": found.group(1), "page": "/room", "token": ENV["FREEMIX_OPERATOR_TOKEN"]}))
        if code != 303:
            fail("signing in to the control room: %d" % code)

    def ask(self, method, path, body=None):
        host = "127.0.0.1:%d" % self.port
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=30)
        link.request(method, path, body, {"Cookie": "; ".join("%s=%s" % c for c in self.jar.items()), "Origin": "http://" + host, "Content-Type": "application/x-www-form-urlencoded"})
        answer = link.getresponse()
        data = answer.read()
        for value in answer.headers.get_all("Set-Cookie") or []:
            name, _, rest = value.partition("=")
            self.jar[name] = rest.split(";")[0]
        link.close()
        return answer.status, data

    def lines(self):
        """What the page writes about pictures, in English."""
        code, data = self.ask("GET", "/room/state")
        if code != 200:
            fail("the control room's state: HTTP %d" % code)
        rows = [row.split("|") for row in json.loads(data)["stats"]]
        return [r[0] + r[2] for r in rows if r[0].startswith(("Pictures ", "Probably enough", "Helps most", "Half the frame"))]


class Agent:
    def __init__(self, control, name):
        self.child = subprocess.Popen([BIN + "/freemix-cli", "mcp", "--control", control, "--project", name], env=ENV, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=sys.stderr, text=True)
        self.count = 0
        self.ask("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "figures", "version": "1"}})
        self.child.stdin.write('{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
        self.child.stdin.flush()

    def ask(self, method, params):
        self.count += 1
        self.child.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.count, "method": method, "params": params}) + "\n")
        self.child.stdin.flush()
        guard = threading.Timer(60, self.child.kill)
        guard.start()
        line = self.child.stdout.readline()
        guard.cancel()
        if not line:
            fail("%s: the MCP server ended or did not answer within 60 s" % method)
        back = json.loads(line)
        if "error" in back:
            fail("%s: %s" % (method, back["error"]))
        return back["result"]

    def stats(self):
        back = self.ask("tools/call", {"name": "execute", "arguments": {"code": "return (await tools.stats.get({})).picture"}})
        if back.get("isError"):
            fail("the agent's program: %s" % json.dumps(back)[:900])
        return back["structuredContent"]["result"]


def work(stats):
    """The slowest frame in a hundred, as measured."""
    return next((r.get("value") for r in stats["rows"] if r["metric"] == "show.work_p99"), None)


def flat(value):
    """Without the parts that say nothing: one answer leaves them out where another writes null."""
    if isinstance(value, dict):
        # An agent reads camelCase.
        return {re.sub("[A-Z]", lambda m: "_" + m.group().lower(), k): flat(v) for k, v in value.items() if v is not None}
    return value


def tenths(us):
    return "%d.%d" % (us // 1000, us % 1000 // 100)


def words(p):
    """The page's lines for the figures of the command line, written here a second time."""
    if p["fits"]:
        return ["Pictures are in time"]
    out = ["Pictures are too slow by: %s ms" % tenths(p["over_us"])]
    if "change" in p:
        c = p["change"]
        what = {"effect": "the effect %s of layer %s in scene %s" % (c.get("name"), c.get("layer"), c.get("scene")), "layer": "layer %s in scene %s" % (c.get("layer"), c.get("scene"))}[c["remove"]]
        out.append("%s: %s, %s ms" % ("Probably enough to take out" if c["enough"] else "Helps most to take out, but is not enough", what, tenths(c["saves_us"])))
    if p["half_rate_fits"]:
        out.append("Half the frame rate would fit")
    return out


def case(name, size, fps, blurs, slow):
    folder = "%s/%s" % (WORK, name)
    os.makedirs(folder)
    bundle = project(folder, size, fps, blurs)
    web, port = ports(2)
    control, log = "127.0.0.1:%d" % port, open(folder + "/log", "w")
    daemon = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(web), "--control-listen", control, "--native-media", "--record-program", folder + "/program.mp4"], env=ENV, stdin=subprocess.DEVNULL, stdout=log, stderr=log)
    agent = None

    def remote():
        r = subprocess.run([BIN + "/freemix-cli", "remote", control, "stats", "--json"], env=ENV, capture_output=True, text=True, timeout=60)
        return json.loads(r.stdout) if r.returncode == 0 else r.stderr

    try:
        end = time.monotonic() + 90
        while True:
            seen = remote()
            if isinstance(seen, dict) and seen.get("picture"):
                break
            if daemon.poll() is not None or time.monotonic() > end:
                said = seen if isinstance(seen, str) else {k: v for k, v in seen.items() if k != "rows"}
                fail("%s: stats never said whether pictures are in time: %s; the log ends: %s" % (name, str(said)[:600], open(folder + "/log").read()[-600:]))
            time.sleep(0.5)
        # Nothing draws Program while no output takes it, and then every show is in time.
        started = subprocess.run([BIN + "/freemix-cli", "remote", control, "record", "start", "1", "--wait"], env=ENV, capture_output=True, text=True, timeout=60)
        if started.returncode:
            fail("%s: the recorder did not start: %s" % (name, started.stderr[:400]))
        # The figures cover the last 256 frames: only frames that were recorded.
        time.sleep(256 / fps + 4)
        seen = remote()
        if slow and isinstance(seen, dict) and seen["picture"]["fits"]:
            print("  %s: still in time here, a slow frame takes %s us" % (name, work(seen)), flush=True)
            return False
        listed = subprocess.run([BIN + "/freemix-cli", "agent", "call", "show.get", "{}", "--control", control], env=ENV, capture_output=True, text=True, timeout=60)
        if listed.returncode:
            fail("%s: show.get: %s" % (name, listed.stderr[:400]))
        browser, agent = Browser(web), Agent(control, json.loads(listed.stdout)["project"])
        agreed, moved = [], 0
        for _ in range(ROUNDS):
            before = remote()
            page, program = browser.lines(), agent.stats()
            after = remote()
            if not isinstance(before, dict) or not isinstance(after, dict):
                fail("%s: stats: %s %s" % (name, str(before)[:300], str(after)[:300]))
            a, b = flat(before["picture"]), flat(after["picture"])
            if a == b:
                if flat(program) != a:
                    fail("%s: an agent reads %s where the command line reads %s" % (name, flat(program), a))
                if page != words(a):
                    fail("%s: the control room writes %s where the command line reads %s" % (name, page, a))
                agreed.append(a)
                if len(agreed) == AGREED:
                    break
            else:
                moved += 1
            # The page's answer is kept for a second.
            time.sleep(1.3)
        print("  %s: a slow frame takes %s us" % (name, work(before)), flush=True)
        print("  %s: %d rounds equal in all three, %d not judged as the figure changed meanwhile; the last: %s | %s" % (name, len(agreed), moved, json.dumps(agreed[-1:]), " / ".join(words(agreed[-1])) if agreed else ""), flush=True)
        if len(agreed) < AGREED:
            fail("%s: fewer than %d rounds could be judged" % (name, AGREED))
        if slow:
            c = agreed[-1].get("change", {})
            if agreed[-1]["fits"] or agreed[-1].get("heaviest_scene") != 2 or c.get("scene") != 2 or not 1 <= c.get("layer", 0) <= (blurs + 7) // 8 or c.get("remove") not in ("effect", "layer"):
                fail("%s: it should say that pictures are late and name a blurred layer: %s" % (name, agreed[-1]))
        print("PASS %s" % name, flush=True)
        return True
    finally:
        if agent:
            agent.child.kill()
        daemon.send_signal(signal.SIGTERM)
        try:
            daemon.wait(40)
        except subprocess.TimeoutExpired:
            daemon.kill()


case("light", (640, 360), 25, 0, False)
# Only a little too slow: a daemon that needs many times a frame's time for each hardly answers anybody.
if not any(case("blurred-%d" % n, (1920, 1080), 30, n, True) for n in (1, 2, 3, 4, 6, 8, 12, 16)):
    fail("no show here was too slow, so nothing was judged")
