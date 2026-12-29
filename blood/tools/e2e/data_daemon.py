"""The real freemixd and freemix-cli in front of the peers of data_feeds.py.

Every mapped title has a twin that an operator types by hand before any feed runs. Both go on Program in
one recording, so what the feed put on air is judged against what a person would have made of the same row.
Of the sources only those in HERE are there: HTTPS, MySQL and MariaDB need a name, TLS and a public address.
"""
import http.client, json, os, secrets, signal, socket, subprocess, time
from program_film import whole_film

BIN, W, H = os.environ["FM_BIN"], 1280, 720
#       input, source, columns of the two text fields, the first row, the row after the restart
MAPPED = [
    (11, "json", ("home", "score"), ("Águilas", "1"), ("Cóndores", "8")),
    (20, "push", ("home", "score"), ("Pushed", "3"), None),
    (21, "pg", ("home", "score"), ("Ñandú", "12"), ("Ñandú", "31")),
    (22, "mysql", ("home", "score"), ("Zürich", "21"), ("Zürich", "44")),
    (23, "maria", ("home", "score"), ("İzmir", "14"), None),
    (26, "sqlite", ("home", "score"), ("Lynx", "5"), None),
    (27, "xlsx", ("Team", "Points"), ("Águilas & Co", "12"), None),
    (29, "irc", ("nick", "text"), ("caster", "Hola mundo rojo"), None),
    (32, "ws", ("home", "score"), ("Web", "4"), None),
]
SAID = {"json": "HTTPS with a bearer", "push": "a signed push", "pg": "PostgreSQL", "mysql": "MySQL 8.4 with caching_sha2_password over TLS", "maria": "MariaDB",
        "sqlite": "SQLite", "xlsx": "a workbook", "irc": "IRC", "ws": "WebSocket"}
TYPED = ("Typed by hand", "9")
TWIN, RESTARTED, OPERATOR = 100, 200, 300
DARK = 50  # between the mean brightness of a title and of the bars


def free_ports(count):
    """Below the range outgoing connections use: the daemon may bind only after it has drawn its decks."""
    held = []
    while len(held) < count:
        one = socket.socket()
        try: one.bind(("127.0.0.1", 20000 + secrets.randbelow(12000))); held.append(one)
        except OSError: one.close()
    ports = [one.getsockname()[1] for one in held]
    for one in held: one.close()
    return ports


def new_show(path):
    """A project of 1280x720 at 25 frames, which software can draw and encode in time."""
    subprocess.run([BIN + "/freemix-cli", "new", path], check=True, stdout=subprocess.DEVNULL)
    with open(path + "/project.json") as f: whole = json.load(f)
    rate = {"num": 25, "den": 1}; saved = whole["project"]["settings"]
    saved["frame_rate"] = rate; saved["video"].update(dims={"width": 1280, "height": 720}, rate=rate)
    with open(path + "/project.json", "w") as f: json.dump(whole, f)


class Run:
    def __init__(self, root):
        self.RUN = str(root)
        self.daemons, self.said = [], []
        self.keys = {k: secrets.token_hex(24) for k in ("operator", "viewer", "admin")}

    def fail(self, why):
        raise RuntimeError(why)

    def close(self):
        for d in self.daemons:
            if d.child.poll() is None:
                d.child.kill()
                d.child.wait()


def need(ok, why):
    if not ok:
        raise RuntimeError(why)


def recorder(d):
    status, raw = d.http("GET", "/api/media/status")
    need(status == 200, (status, raw[:300]))
    m = json.loads(raw)
    row = next(r for r in m["destinations"] if r["kind"] == "recorder" and r["id"] == 1)
    need(row["accepted"] and not row.get("dropped") and not row.get("repeated"), row)
    # The current frame has already been handed to the recorder.
    return m["frame"] - row["accepted"] + 1


def read(*args):
    return subprocess.check_output(args, stdin=subprocess.DEVNULL, timeout=25)


class Daemon:
    count = 0

    def __init__(self, p, bundle, *more, feeds=None, extra=(), wait=60, pin_cores=4):
        Daemon.count += 1
        self.p, self.log = p, "%s/daemon%d.log" % (p.RUN, Daemon.count)
        self.port, self.control = free_ports(2)
        self.keys = p.keys
        env = {k: v for k, v in os.environ.items() if not k.startswith(("FREEMIX", "PG", "XDG"))}
        env.update(HOME=p.RUN + "/home", FREEMIX_OPERATOR_TOKEN=self.keys["operator"], FREEMIX_VIEWER_TOKEN=self.keys["viewer"], FREEMIX_ADMIN_TOKEN=self.keys["admin"])
        args = [BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(self.port), "--control-listen", "127.0.0.1:%d" % self.control, *more]
        if feeds:
            args += ["--data-feeds", feeds]
            env.update({"FREEMIXD_FEED_" + k: v for k, v in p.SECRETS.items()})
        os.makedirs(env["HOME"], exist_ok=True)
        env.update(extra)
        # With 16 or more cores x264 can hold back too many pictures.
        # Tests that do not use it can request the whole host.
        pin = None
        if pin_cores and hasattr(os, "sched_setaffinity"):
            allowed = sorted(os.sched_getaffinity(0))[-pin_cores:]
            pin = lambda: os.sched_setaffinity(0, allowed)
        self.child = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=open(self.log, "w"), stderr=subprocess.STDOUT,
                                     env=env, preexec_fn=pin)
        p.daemons.append(self)
        end = time.monotonic() + wait
        while True:
            try:
                if self.http("GET", "/api/status", key="viewer")[0] == 200: break
            except OSError: pass
            if self.child.poll() is not None or time.monotonic() > end: self.bad("the daemon did not start")
            time.sleep(0.05)
        self.serial = 0

    def bad(self, why):
        self.p.fail("%s\n%s" % (why, open(self.log).read()[-2500:]))

    def http(self, method, path, body=None, key="operator"):
        link = http.client.HTTPConnection("127.0.0.1", self.port, timeout=10)
        try:
            link.request(method, path, body if isinstance(body, bytes) or body is None else json.dumps(body), {"Authorization": "Bearer " + self.keys[key], "Content-Type": "application/json"})
            r = link.getresponse(); return r.status, r.read()
        finally: link.close()

    def cli(self, *words, key="admin", ok=True):
        r = subprocess.run([BIN + "/freemix-cli", *words], stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=40, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=self.keys[key]))
        self.p.said.append(r.stdout + r.stderr)
        if ok and r.returncode: self.bad("freemix-cli %s: %s %s" % (" ".join(words)[:200], r.stdout[-500:], r.stderr[-500:]))
        return r.stdout

    def feed(self, *words, **more): return self.cli("remote", "127.0.0.1:%d" % self.control, *words, **more)

    def agent(self, method, values, grant=None):
        more = ["--grant", "graphics-read"]
        if grant:
            now = self.agent("show.get", {}); self.serial += 1
            values = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey="feeds-%d-%d" % (self.port, self.serial))
            more = ["--project", now["project"], "--grant", grant]
        return json.loads(self.cli("agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % self.control, *more))

    def title(self, number): return self.agent("titles.get", {"title": str(number)})

    def words(self, number): return tuple(str(f.get("text", f.get("value"))) for f in sorted(self.title(number)["fields"], key=lambda f: int(f["field"]))[:2])

    def type(self, number, row):
        self.agent("titles.setFields", {"title": str(number), "titleRevision": self.title(number)["titleRevision"], "fields": [{"field": str(i + 1), "text": t} for i, t in enumerate(row)]}, "edit")

    def shows(self, number, row, seconds=30):
        end = time.monotonic() + seconds
        while (seen := self.words(number)) != row:
            if time.monotonic() > end: self.bad("title %d shows %r, not %r; feeds: %s" % (number, seen, row, self.feed("feeds", "--details")[-1500:]))
            time.sleep(0.1)

    def rows(self): return {r["mapping"]: r for r in self.agent("feeds.mappings", {})["mappings"]}

    def state(self, name, wanted, seconds=20):
        end = time.monotonic() + seconds
        while (row := self.rows()[name])["state"] != wanted:
            if time.monotonic() > end: self.bad("mapping %s is %r" % (name, row))
            time.sleep(0.1)
        return row

    def cut(self, number):
        """Asks for the input on Program. Something else may change the show in between, so a 409 is tried again, like a 503, and both are told."""
        began, refused, keys = time.monotonic(), [], {}
        if self.program() == number: return began
        while True:
            now = json.loads(self.http("GET", "/api/status", key="viewer")[1])
            # An input that is in Preview already is refused there, and one that is on its way to Program must not be cut away again.
            steps = [("preview", {"input": number})] if now["desired_preview"] != number else []
            for what, body in steps + [("cut", {})] if now["desired_program"] != number else []:
                # A 503 can also mean "taken, and may still be done". The same key asks for that one again; a new key would cut twice.
                if what not in keys: self.serial += 1; keys[what] = "cut-%d-%d" % (self.port, self.serial)
                status, raw = self.http("POST", "/api/switch/" + what, dict(body, idempotency_key=keys[what]))
                if status != 503: del keys[what]
                if status == 200: continue
                refused.append((what, status, raw.decode("utf-8", "replace")[:200]))
                if status not in (409, 503): self.bad("cut to %d: %r" % (number, refused))
                break
            at = time.monotonic()
            if self.program() == number:
                if refused: print("info the cut to %d came after %d refusals in %.1f s: %r" % (number, len(refused), at - began, sorted(set(refused))), flush=True)
                return at
            if at > began + 15: self.bad("cut to %d: not done in 15 s, %d refusals: %r" % (number, len(refused), sorted(set(refused))))
            time.sleep(0.1)

    def program_is(self, dark, seconds=60):
        end, seen = time.monotonic() + seconds, None
        while seen is None or (seen < DARK) != dark:
            if time.monotonic() > end: self.bad("Program has no %s after %d s: brightness %r" % ("title" if dark else "bars", seconds, seen))
            time.sleep(0.1); status, png = self.http("GET", "/api/monitor/program", key="viewer")
            seen = level(png) if status == 200 else None

    def program(self): return json.loads(self.http("GET", "/api/status", key="viewer")[1])["realized_program"]

    def stop(self):
        began = time.monotonic(); self.child.send_signal(signal.SIGTERM)
        try: code = self.child.wait(20)
        except subprocess.TimeoutExpired: self.bad("SIGTERM did not end the daemon in 20 s")
        if code: self.bad("SIGTERM ended the daemon with %d" % code)
        return time.monotonic() - began


# ---- pixels ---------------------------------------------------------------
def frame(path, at):
    r = subprocess.run(["ffmpeg", "-v", "error", "-ss", "%.3f" % at, "-i", path, "-frames:v", "1", "-vf", "scale=%d:%d" % (W, H), "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True, check=True)
    return r.stdout if len(r.stdout) == W * H else None


def ink(a):
    """The box of what is not background, which a title input leaves black."""
    lit = [i for i in range(0, W * H, 3) if a[i] > 60]
    if len(lit) < 500: return None
    xs, ys = [i % W for i in lit], [i // W for i in lit]
    return min(xs), min(ys), max(xs) + 1, max(ys) + 1


def differ(a, b, box):
    """(mean difference, share of pixels off by more than 40) inside the box"""
    total = loud = count = 0
    for y in range(box[1], box[3]):
        for p, q in zip(a[y * W + box[0]:y * W + box[2]], b[y * W + box[0]:y * W + box[2]]):
            d = abs(p - q); total += d; loud += d > 40; count += 1
    return total / count, loud / count


def level(png):
    """The mean brightness, 0 to 255. The bars are bright; a title input is black around its lower third."""
    small = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", "scale=32:18", "-f", "rawvideo", "-pix_fmt", "gray", "-"], input=png, capture_output=True).stdout
    return sum(small) / len(small) if small else None


def judge(p, record, order, pairs, what):
    """`order` are the titles as they went on Program, each between two stretches of bars: a busy machine stretches time, but keeps the order."""
    record = whole_film(record)
    if subprocess.run(["ffprobe", "-v", "error", record], capture_output=True, text=True).stderr: p.fail("ffprobe refuses the recording")
    small = subprocess.run(["ffmpeg", "-v", "error", "-i", record, "-vf", "fps=20,scale=32:18", "-f", "rawvideo", "-pix_fmt", "gray", "-"], capture_output=True, check=True).stdout
    dark = [sum(small[i:i + 576]) / 576 < DARK for i in range(0, len(small), 576)]
    starts = [i for i in range(1, len(dark)) if dark[i] and not dark[i - 1]]
    spans = [(i, next((k for k in range(i, len(dark)) if not dark[k]), len(dark))) for i in starts]
    if len(spans) != len(order): p.fail("%d titles went on Program, and the recording has %d between its bars: %r" % (len(order), len(spans), spans))
    shots = {n: frame(record, (a + (b - a) * 0.6) / 20) for n, (a, b) in zip(order, spans)}
    if any(s is None for s in shots.values()): p.fail("a title of the recording cannot be read")
    worst, nearest = (0, 0), 255
    for fed, typed in pairs:
        box = ink(shots[typed])
        if box is None: p.fail("title %d is not on Program" % typed)
        mean, loud = differ(shots[fed], shots[typed], box); worst = max(worst, (mean, loud))
        if mean > 0.4 or loud > 0.002: p.fail("title %d is not its twin %d: mean %.2f, %.2f%% loud, in %r" % (fed, typed, mean, 100 * loud, box))
        for _, other in pairs:
            if other != typed: nearest = min(nearest, differ(shots[fed], shots[other], box)[0])
    if len(pairs) > 1 and nearest < 2 * max(worst[0], 0.2): p.fail("the judge cannot tell titles apart (%.2f against %.2f)" % (nearest, worst[0]))
    p.passed("%s: %d titles filled by feeds match the ones typed by hand, on Program in FFmpeg's recording (mean difference at most %.2f of 255 with %.2f%% of pixels off by over 40; any other title differs by at least %.2f)" % (what, len(pairs), worst[0], 100 * worst[1], nearest))


def on_air(d, order):
    """Takes each title to Program and the bars after it. Every step waits until Program has the picture, however long a busy machine needs."""
    d.cut(1); d.program_is(dark=False)
    for number in order:
        d.cut(number); d.program_is(dark=True); time.sleep(1)
        d.cut(1); d.program_is(dark=False); time.sleep(0.5)
    return order


# ---- the show -------------------------------------------------------------
def run(p):
    p.daemons, p.said, p.keys = [], [], {role: secrets.token_hex(32) for role in ("operator", "viewer", "admin")}
    try: show(p)
    finally:
        for d in p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


def show(p):
    bundle, mapped = p.RUN + "/show.freemix", [m for m in MAPPED if m[1] in p.HERE]
    row_of, later_of = {m[1]: m[3] for m in mapped}, {m[1]: m[4] for m in mapped if m[4]}
    # The title of `late` is typed over just before an end, and its source then gets each of these rows.
    if "maria" in p.HERE:
        late, late_map, late_rows = 23, "m-maria", [("Bursa", "15"), ("Adana", "16")]
        def late_gets(row): p.my("mariadb", "UPDATE showdb.game SET home = '%s', score = %s WHERE id = 1" % row)
    else:
        late, late_map, late_rows = 27, "m-xlsx", [("Águilas & Co", "15"), ("Águilas & Co", "16")]
        def late_gets(row): os.replace(p.workbook(int(row[1])), os.path.join(p.FILES, "teams.xlsx"))
    Daemon.count = 0
    new_show(bundle)
    d = Daemon(p, bundle)
    typed = {}
    for number, _, _, first, later in mapped:
        typed[number + TWIN] = first
        if later: typed[number + RESTARTED] = later
    typed[26 + OPERATOR] = TYPED
    for number in [m[0] for m in mapped] + sorted(typed):
        d.agent("designs.create", {"title": str(number), "name": "Title %d" % number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")
    for number, row in typed.items(): d.type(number, row)
    d.stop()

    base = {s["id"]: s for s in p.sources}
    for name, port in (("mysql", 3410), ("maria", 3420)):
        base[name] = {"id": name, "interval_ms": 1000, "stale_ms": 4000, "mysql": {"host": "db.example.test", "port": port, "private": True, "user": "feed", "database": "showdb",
                      "secret_env": "FREEMIXD_FEED_" + name.upper(), "query": "SELECT home, score FROM game ORDER BY id"}}
    titles = [{"id": "m-" + name, "source": name, "input": n, "row": 0,
               "fields": [{"field": i + 1, "column": c, "kind": "text"} for i, c in enumerate(columns)]} for n, name, columns, _, _ in mapped]
    # Kept from the probe's file: a source whose address is private. Here nothing may read it.
    inside = {"id": "inside", "https": {"url": "https://other.example.test/score.json"}, "format": "json", "interval_ms": 1000, "stale_ms": 4000}
    if "json" in p.HERE: titles.append({"id": "m-inside", "source": "inside", "input": 11 + TWIN, "row": 0, "fields": [{"field": 1, "column": "home", "kind": "text"}]})
    config = p.SHARED + "/daemon-feeds.json"
    with open(config, "w") as f: json.dump({"version": 1, "sources": [base[m[1]] for m in mapped] + ([inside] if "json" in p.HERE else []), "titles": titles}, f)
    os.chmod(config, 0o600)

    record = p.RUN + "/first.mp4"
    d = Daemon(p, bundle, "--record-program", record, "--record-on-start", feeds=config)
    p.irc.joined("fmplain"); p.irc.say("Hola \x02mundo\x02 \x0304rojo")
    p.ws.ready(1); p.ws.send('{"home":"Web","score":4}')

    def push(home, n):
        body, stamp = p.score(home, n).encode(), int(time.time() * 1000)
        mark = p.hmac.new(p.PUSH.encode(), b"freemix-data-push-v1\npush\n%d\n" % stamp + body, "sha256").hexdigest()
        link = http.client.HTTPConnection("127.0.0.1", d.port, timeout=10)
        link.request("POST", "/v1/data/push", body, {"X-FreeMix-Timestamp": str(stamp), "X-FreeMix-Signature": mark, "Content-Type": "application/json"})
        r = link.getresponse(); text = r.read(); p.said.append(text.decode("utf-8", "replace")); return r.status
    end = time.monotonic() + 90
    while (code := push("Pushed", 3)) != 202:  # a push may not carry a stamp from before the start
        if time.monotonic() > end: d.bad("a signed push got %d" % code)
        time.sleep(1.1)
    for number, _, _, first, _ in mapped: d.shows(number, first)
    p.passed("daemon: the rows of %s reach their titles" % ", ".join(SAID[m[1]] for m in mapped))
    if "json" in p.HERE:
        if p.State.hits.get("other/score.json"): d.bad("a private address was read")
        p.passed("daemon: an HTTPS source on a private address is never read")
    holds = on_air(d, [n for m in mapped for n in (m[0], m[0] + TWIN)])

    # ---- the desk: CLI and agent
    desk, title, now, then = ("m-json", 11, row_of["json"], ("Second", "77")) if "json" in p.HERE else ("m-pg", 21, row_of["pg"], ("Reds", "7"))
    text = d.feed("feed", "preview", desk, "1")
    if then[0] not in text or d.words(title) != now: d.bad("feed preview: " + text)
    d.feed("feed", "row", desk, "1"); d.shows(title, then); d.feed("feed", "previous", desk); d.shows(title, now)
    if "m-xlsx" not in d.feed("feeds", key="operator") or "xlsx" not in d.feed("feeds", "sources"): d.bad("the lists of feeds")
    if d.cli("remote", "127.0.0.1:%d" % d.control, "feed", "row", desk, "1", key="operator", ok=False).strip(): d.bad("an operator may change a feed")
    p.passed("CLI: feeds, feed preview, row and previous work over --control, and an operator's token changes nothing")
    d.state(desk, "current")  # The title has the row a moment before its feed has the receipt.
    now = d.agent("show.get", {})
    code = """const page = await tools.feeds.mappings({});
const row = page.mappings.find(r => r.mapping === "DESK");
const seen = await tools.data.preview({ mapping: "DESK", row: 1 });
return { states: page.mappings.map(r => r.mapping + " " + r.state), fields: seen };""".replace("DESK", desk)
    got = json.loads(d.cli("code", "--grant", "graphics-read", "--control", "127.0.0.1:%d" % d.control, "--eval", code))["result"]
    if desk + " current" not in got["states"]: d.bad("agent session: %r" % got)
    p.passed("agent: one Code Mode session lists the mappings and previews a row")

    # ---- an operator's text wins, and the mapping waits
    d.type(26, TYPED); p.sqlite("UPDATE game SET score=6 WHERE id=2;"); held = d.state("m-sqlite", "conflict")
    if d.words(26) != TYPED: d.bad("the feed wrote over the operator")
    # This edit meets no new row before the daemon ends, so only the project can tell the next run about it.
    d.type(late, TYPED); time.sleep(1.5)
    if d.words(late) != TYPED: d.bad("the feed wrote over an edit without a new row")
    took = d.stop(); judge(p, record, holds, [(m[0], m[0] + TWIN) for m in mapped], "first run")
    p.passed("SIGTERM ends the daemon in %.1f s with exit code 0 while every source is live" % took)

    # ---- the same again after a restart, with new rows waiting
    if "json" in p.HERE: p.put("/score.json", p.score(later_of["json"][0], int(later_of["json"][1])), tag='"two"')
    p.psql("UPDATE game SET score = 31 WHERE id = 1"); p.sqlite("UPDATE game SET home='Puma', score=7 WHERE id=2;")
    if "mysql" in p.HERE: p.my("mysql84", "UPDATE showdb.game SET score = 44 WHERE id = 1")
    late_gets(late_rows[0]); newer = [m for m in mapped if m[4]]
    record = p.RUN + "/second.mp4"
    d = Daemon(p, bundle, "--record-program", record, "--record-on-start", feeds=config)
    for m in newer: d.shows(m[0], m[4])
    d.state("m-sqlite", "conflict"); time.sleep(2)
    if d.words(26) != TYPED or d.rows()["m-sqlite"]["state"] != "conflict": d.bad("the held mapping wrote after the restart")
    d.state(late_map, "conflict")
    if d.words(late) != TYPED: d.bad("an edit that no row had met before the restart was overwritten")
    p.passed("restart: the feeds go on with the newest rows; the held mapping still waits, and an edit that no new row had met before the restart is kept too")
    # The same without any goodbye: the project was journaled with each edit.
    d.feed("feed", "resume", late_map, "revision:%s" % d.title(late)["titleRevision"]); d.shows(late, late_rows[0]); d.type(late, TYPED); d.child.kill(); d.child.wait()
    late_gets(late_rows[1])
    d = Daemon(p, bundle, "--record-program", p.RUN + "/third.mp4", "--record-on-start", feeds=config); record = p.RUN + "/third.mp4"
    d.state(late_map, "conflict"); d.state("m-sqlite", "conflict")
    for m in newer: d.shows(m[0], m[4])
    time.sleep(2)
    if d.words(late) != TYPED or d.words(26) != TYPED: d.bad("an edit was overwritten after SIGKILL")
    p.passed("SIGKILL right after an operator's edit: the next run keeps the edit and holds the mapping")
    holds = on_air(d, [n for m in newer for n in (m[0], m[0] + RESTARTED)] + [26, 26 + OPERATOR, late])
    d.feed("feed", "resume", "m-sqlite", "revision:%s" % d.title(26)["titleRevision"]); d.shows(26, ("Puma", "7"))
    d.feed("feed", "resume", late_map, "revision:%s" % d.title(late)["titleRevision"]); d.shows(late, late_rows[1])
    p.passed("restart: resuming it from the CLI lets the row through")
    shown = "".join(open("/proc/%d/%s" % (d.child.pid, "cmdline")).read() for _ in (0,)) + subprocess.run(["ps", "-eo", "args"], capture_output=True, text=True).stdout
    d.stop(); judge(p, record, holds, [(m[0], m[0] + RESTARTED) for m in newer] + [(26, 26 + OPERATOR), (late, 26 + OPERATOR)], "second run")

    # ---- secrets
    places = 0
    for folder in (bundle, p.RUN):
        for at, _, names in os.walk(folder):
            for name in names:
                path = os.path.join(at, name)
                if name.endswith((".mp4", ".log.irc")) or not os.path.isfile(path): continue
                shown += open(path, "rb").read().decode("latin-1"); places += 1
    shown += "".join(p.said) + open(config).read()
    for name, value in {**p.SECRETS, **p.keys}.items():
        if value in shown: p.fail("the secret %s was shown" % name)
    p.passed("no secret or token is in ps, the project and its journal, the state folder, the logs or an answer (%d files, %d answers)" % (places, len(p.said)))
