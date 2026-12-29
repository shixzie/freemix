"""The runs behind slow_disk.sh. Linux only.

usage: slow_disk.py DAEMON SHIM WORK SECONDS CASE...     CASE = healthy|evenUS|sync|blink|all|recsync|recall|killed : edits per second : cuts per second [: calls per second]
                                                         or web

`sync` holds every sync of the project's files for 2 s, once every 5 s; `blink` for 200 ms, once every second.
`even1000` makes each of them 1000 us longer and nothing else: with WORK in memory, a disk that is as fast in every run. `all` also holds writes, renames and creating
files. `recsync` and `recall` do the same to the folder of the recording instead of the project. Each run records Program.
It fails if the show's thread writes, syncs, renames, creates or removes any file of the project during the show, or if the show skips a
frame while only the project's disk is slow. On a healthy disk 50 edits a second are judged always: no command refused, and none
waits 100 ms for its answer. Above 50, journal_busy refusals are measured separately unless SLOW_STRICT_BUSY=1.
Other faults, such as missing answers, fail at any rate. `calls` adds two callers who get one answer each time, one over the vMix HTTP
API and one over vMix TCP. Their answer polls cannot buy a second wait on top of the shared frame budget. The run fails if
one such poll costs more than a quarter frame, if the daemon skips a frame, if it counts different unknown outcomes, or if a command that was
accepted or left unknown is missing when the project reopens. `web` adds an input on the Inputs page while one sync of 2 s holds the
project: the page must say that nobody confirmed it, its link must lead back to the list with the input on it, and the same form sent again
must be refused as a conflict and add nothing. The shim must actually stall a project write in the
sync, blink and all caller cases. `killed` kills the daemon at a random moment and opens the
project again: every accepted command must be there, and no more than one queue of others. Frame counters come from
StatisticsRequest on the release daemon. Detailed per-tick timings are optional for instrumented builds. What a preload cannot model: a kernel that stalls inside other calls (reads, stat,
memory reclaim), a slow device under the recording, and the order in which a real disk loses what was not synced.
"""
import collections, html, http.client, json, mmap, os, random, re, secrets, shutil, signal, socket, struct, subprocess, sys, threading, time, urllib.parse, urllib.request

DAEMON, SHIM, WORK, SECONDS, CASES = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4]), sys.argv[5:]
FPS, STALL, EVERY = 30, 2.0, 5.0
# Polls should not sleep at all. Allow for scheduling on a busy test machine.
HOLD_MS = 1000 / FPS / 4
KEY, DESK_KEY = secrets.token_hex(32), secrets.token_hex(32)
with open("pkgs/protocol/version.blood") as f:
    text = f.read()
VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text).group(1)) for k in ("major", "minor")}


def ports(n):
    held = [socket.socket() for _ in range(n)]
    for s in held: s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held: s.close()
    return out


def rank(xs, p):
    xs = sorted(xs)
    return xs[min(len(xs) - 1, int(len(xs) * p))] if xs else float("nan")


class Client:
    """One session. Its reader keeps the time of each answer, so sending never waits for one."""
    def __init__(self, port, log):
        self.log, self.mine, self.lock = log, [], threading.Lock()
        self.s = socket.create_connection(("127.0.0.1", port), 5)
        self.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        self.s.sendall(("Bearer %s\r\n" % KEY).encode())
        self.last = []
        self.sent, self.took, self.words, self.gone = {}, {}, collections.Counter(), None
        self.ready, self.page, self.top, self.access = threading.Event(), None, 0, None
        self.say({"Handshake": {"0": {"protocol": VERSION, "build": "0.1.0", "client_type": "Cli", "desired_role": "Admin", "resume_cursor": None}}})
        threading.Thread(target=self.read, daemon=True).start()
        if not self.ready.wait(5): raise SystemExit("FAIL no handshake: %s" % self.gone)

    def say(self, m):
        self.mine.append(json.dumps(m)[:300])
        with self.lock: self.s.sendall((json.dumps({"Client": {"0": m}}, separators=(",", ":")) + "\n").encode())

    def read(self):
        rest = b""
        self.s.settimeout(None)
        while True:
            try: got = self.s.recv(1 << 20)
            except OSError as e: self.gone = str(e); return
            if not got: self.gone = "hung up"; return
            at = time.monotonic()
            *lines, rest = (rest + got).split(b"\n")
            for raw in lines:
                self.last = (self.last + [raw[:400]])[-4:]
                if b"andshake" in raw[:80]: self.ready.set()
                if b"eartbeat" in raw[:60]:
                    beat = list(json.loads(raw)["Server"]["0"].values())[0]["0"]
                    self.say({"HeartbeatAcknowledgement": {"0": {"server": beat["server"], "heartbeat_sequence": beat["sequence"], "received_at_ms": int(time.time() * 1000)}}})
                    continue
                if b"tatistics" in raw[:80]: self.page = raw
                if b"WebAccess" in raw[:80]: self.access = raw
                if b"ommandResult" not in raw[:80] and b"command_result" not in raw[:80]: continue
                m = re.search(rb'"id":"([^"]+)"', raw)
                if not m or m.group(1) not in self.sent: continue
                good = b"Accepted" in raw or b'"accepted"' in raw
                self.words["accepted" if good else re.search(rb'"code":"([^"]*)"', raw).group(1).decode()] += 1
                self.took[m.group(1)] = (at, good)
                if good: self.top = max(self.top, int(re.search(rb'"revision":"?(\d+)', raw).group(1)))

    def command(self, payload):
        n = secrets.token_hex(8)
        self.sent[n.encode()] = time.monotonic()
        if self.gone:
            print("DAEMON SAID", "\n".join(l[:300] for l in open(self.log).read().splitlines() if l[:4] not in ("TICK", "WAKE", "DISK"))[-1800:])
            print("LAST LINES", "\n".join(repr(l[:300]) for l in self.last))
            raise SystemExit("FAIL the session ended: %s, sent %s, daemon: %s, after %s" % (self.gone, self.mine[-2:], "|".join(l for l in open(self.log).read().splitlines() if l[:4] not in ("TICK", "WAKE", "DISK"))[-900:], [l[:160] for l in self.last]))
        self.say({"Command": {"0": {"protocol": VERSION, "id": n, "idempotency_key": n, "payload": payload, "expected_revision": None, "deadline_ms": None}}})


class Caller(threading.Thread):
    """Sends one command after another and takes the one answer to each. Never sends one again."""
    def __init__(self, kind, port, each, stop):
        super().__init__(daemon=True)
        self.kind, self.port, self.each, self.stop, self.took, self.words, self.odd = kind, port, each, stop, [], collections.Counter(), []
        self.failure = None

    def http(self, n):
        ask = urllib.request.Request("http://127.0.0.1:%d/api/?Function=SetVolume&Input=1&Value=%d" % (self.port, n), headers={"Authorization": "Bearer " + DESK_KEY})
        try:
            with urllib.request.urlopen(ask, timeout=30) as r: return r.status, r.read().decode("utf-8", "replace")
        except urllib.error.HTTPError as e: return e.code, e.read().decode("utf-8", "replace")

    def tcp(self, n):
        self.s.sendall(b"FUNCTION SetVolume Input=2&Value=%d\r\n" % n)
        line = self.lines.readline().decode("utf-8", "replace")
        return 200 if line.startswith("FUNCTION OK") else 503, line

    def run(self):
        try:
            self.calls()
        except Exception as error:
            self.failure = str(error)

    def calls(self):
        if self.kind == "tcp":
            self.s = socket.create_connection(("127.0.0.1", self.port), 30)
            self.lines = self.s.makefile("rb"); self.lines.readline()
        n, at = 0, time.monotonic()
        while at < self.stop:
            n += 1
            sent = time.monotonic()
            code, text = (self.http if self.kind == "http" else self.tcp)(20 + n % 60)
            self.took.append((time.monotonic() - sent) * 1e6)
            word = "accepted" if code == 200 else "unknown" if "outcome unknown" in text else "busy" if "journal_busy" in text else "refused"
            self.words[word] += 1
            if word == "refused": self.odd.append(text[:160])
            at += self.each
            time.sleep(max(0, at - time.monotonic()))


def web(case, port, gate, desk):
    """One form of the Inputs page on a project whose disk stands still, as a browser without a script sends it."""
    jar, faults = {}, []

    def check(what, good, seen):
        print("   web: %s: %s" % (what, "yes" if good else "NO, " + str(seen)[:600]))
        if not good: faults.append("%s: %s: %s" % (case, what, str(seen)[:600]))

    def fetch(method, path, form=None):
        link = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
        link.request(method, path, urllib.parse.urlencode(form) if form else None, {"Cookie": "; ".join("%s=%s" % c for c in jar.items()),
            "Origin": "http://127.0.0.1:%d" % port, "Content-Type": "application/x-www-form-urlencoded"})
        answer = link.getresponse()
        for line in answer.headers.get_all("Set-Cookie") or []:
            name, value = line.split(";", 1)[0].split("=", 1)
            jar[name] = value
        body = answer.read().decode()
        link.close()
        return answer.status, body

    # Only a paired device can have the role that may add inputs: the pages take no key of an administrator.
    desk.say({"WebAccessRequest": {"0": {"request_id": "pair", "action": {"Pair": {"role": "Graphics"}}}}})
    until = time.monotonic() + 5
    while desk.access is None and time.monotonic() < until: time.sleep(0.02)
    offer = re.search(rb'"link_code":"([^"]+)"', desk.access or b"")
    if not offer:
        check("a device can be paired", False, desk.access)
        bad.extend(faults); return
    rows = lambda page: re.findall(r"id='input-(\d+)'", page)
    word = re.search(r"name='csrf' value='([0-9a-f]+)'", fetch("GET", "/inputs?lang=en")[1])
    code, page = fetch("POST", "/login", {"csrf": word.group(1) if word else "", "page": "/inputs", "code": offer.group(1).decode(), "name": "slow disk"})
    if code not in (302, 303):
        check("the device signs in", False, (code, re.findall("<h1>(.*?)</h1>", page)))
        bad.extend(faults); return
    code, page = fetch("GET", "/inputs?lang=en")
    adder = re.search(r"id='input-new'.*?</form>", page, re.S)
    if not adder:
        check("the Inputs page offers a new input", False, (code, page))
        bad.extend(faults); return
    before, name = rows(page), "Late %s" % secrets.token_hex(4)
    form = {html.unescape(k): html.unescape(v) for k, v in re.findall(r"<input type='hidden' name='([^']*)' value='([^']*)'>", adder.group(0))}
    form.update(op="input-add", source="bars", name=name)
    gate[8:16] = struct.pack("=Q", 1)
    gate[0:8] = struct.pack("=Q", int((time.monotonic() + STALL) * 1e9))
    sent = time.monotonic()
    code, told = fetch("POST", "/action?lang=en", form)
    check("the answer comes while the disk stands still, and is 503", code == 503 and time.monotonic() - sent < STALL / 2, (code, time.monotonic() - sent, told))
    check("it says that nobody confirmed the change", "<h1>The show did not confirm this. Look before you repeat it.</h1>" in told, told)
    check("it does not ask for a repeat", "Try again later" not in told, told)
    back = [html.unescape(x) for x in re.findall(r"<a [^>]*?\bhref='([^']*)'", told)]
    check("its link leads to the Inputs page", len(back) == 1 and urllib.parse.urlsplit(back[0]).path == "/inputs", back)
    if len(back) == 1:
        until = time.monotonic() + STALL + 5
        while True:
            code, page = fetch("GET", back[0])
            if name in page or time.monotonic() > until: break
            time.sleep(0.1)
        after = rows(page)
        check("the new input is there once the disk is back", code == 200 and name in page and len(after) == len(before) + 1, (code, before, after))
        code, told = fetch("POST", "/action?lang=en", form)
        check("the same form sent again is a conflict", code == 409, (code, told))
        code, page = fetch("GET", back[0])
        check("and adds no input", code == 200 and rows(page) == after, (code, after, rows(page)))
    bad.extend(faults)


def cpu():
    """What the machine's owner took from it so far, and all time, in ticks."""
    t = [int(x) for x in open("/proc/stat").readline().split()[1:9]]
    return t[7], sum(t)


def run(case):
    disk, edits, cuts, calls = (case.split(":") + ["0"] * 3)[:4]
    edits, cuts, calls = float(edits), float(cuts), float(calls)
    d = "%s/%s" % (WORK, case.replace(":", "-"))
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d + "/home", 0o700); os.mkdir(d + "/rec")
    root = d + "/s.freemix"
    with open(d + "/gate", "wb") as f: f.write(bytes(16))
    f = open(d + "/gate", "r+b")
    gate = mmap.mmap(f.fileno(), 16)
    http_port, control, vmix, vmixhttp = ports(4)
    stall, every = (0.2, 1.0) if disk == "blink" else (STALL, EVERY)
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=DESK_KEY, FREEMIX_VIEWER_TOKEN=secrets.token_hex(32), FREEMIX_ADMIN_TOKEN=KEY)
    subprocess.run([DAEMON, "serve", root, "--port", str(http_port), "--control-listen", "127.0.0.1:%d" % control, "--once"], env=env, check=True, timeout=30, stdout=subprocess.DEVNULL, stderr=open(d + "/warm", "w"))
    env.update(LD_PRELOAD=SHIM, SLOW_ROOT=d + "/rec" if disk.startswith("rec") else root, SLOW_SEE=d, SLOW_GATE=d + "/gate", SLOW_LOG=d + "/calls", SLOW_EVEN=disk[4:] if disk.startswith("even") else "0")
    log = open(d + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", root, "--port", str(http_port), "--control-listen", "127.0.0.1:%d" % control, "--native-media",
                          "--record-program", d + "/rec/a.mp4", "--record-on-start"]
                         + (["--vmix-listen", "127.0.0.1:%d" % vmix, "--vmix-http-listen", "127.0.0.1:%d" % vmixhttp] if calls else []), stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    try:
        end = time.time() + 30
        while True:
            try: c = [Client(control, d + "/log") for _ in range(4)]; break
            except OSError:
                if time.time() > end or p.poll() is not None: raise SystemExit("FAIL the daemon does not start: " + open(d + "/log").read()[-800:])
                time.sleep(0.1)
        time.sleep(3)
        if disk == "web":
            print("== web")
            web(case, http_port, gate, c[0])
            p.send_signal(signal.SIGTERM)
            if p.wait(60): bad.append("web: daemon exited %s" % p.returncode)
            return
        started, before = time.monotonic(), cpu()
        stop = started + (random.uniform(1, 6) if disk == "killed" else SECONDS)
        due = []
        if edits: due += [(started + i / edits, "edit", i) for i in range(int(SECONDS * edits))]
        if cuts: due += [(started + (i + 0.37) / cuts, "cut", i) for i in range(int(SECONDS * cuts))]
        kinds, stalls, next_stall = {}, [], started + 2
        callers = [Caller("http", vmixhttp, 1 / calls, stop), Caller("tcp", vmix, 1 / calls, stop)] if calls else []
        for x in callers: x.start()
        for at, kind, i in sorted(d for d in due if d[0] < stop) + [(stop, "", 0)]:
            while time.monotonic() < at or (kind == "" and time.monotonic() < stop):
                if disk != "healthy" and not disk.startswith("even") and time.monotonic() >= next_stall and next_stall + stall < stop:
                    gate[8:16] = struct.pack("=Q", 1 if (disk.endswith("sync") or disk == "blink") else 2)
                    gate[0:8] = struct.pack("=Q", int((next_stall + stall) * 1e9))
                    stalls.append((next_stall, next_stall + stall)); next_stall += every
                time.sleep(max(0, min(0.002, at - time.monotonic())))
            if not kind: break
            who = c[0] if kind == "cut" else c[1 + i % 3]
            who.command("Cut" if kind == "cut" else {"RenameInput": {"input": 1 + i % 2, "name": "name %d" % i}})
            kinds[list(who.sent)[-1]] = kind
        if disk == "killed":
            time.sleep(random.uniform(0, 0.02))
            open_ = sum(len(x.sent) - len(x.took) for x in c)
            p.kill(); p.wait()
            took = time.monotonic() - started
            again = subprocess.run([DAEMON, "serve", root, "--port", str(http_port), "--control-listen", "127.0.0.1:%d" % control, "--once"], env=dict(env, LD_PRELOAD=""), timeout=60, capture_output=True, text=True)
            opened = re.search(r"shutdown complete at revision (\d+)", again.stdout + again.stderr)
            top, taken = max(x.top for x in c), sum(x.words["accepted"] for x in c)
            print("== %s: killed after %.2f s with %d commands unanswered, %d accepted up to revision %d, opened again at %s" % (case, took, open_, taken, top, opened and opened.group(1)))
            if again.returncode or not opened or not top <= int(opened.group(1)) <= top + 64 + 4: bad.append("%s: accepted up to revision %d, opened again: %s %s" % (case, top, opened and opened.group(1), (again.stdout + again.stderr)[-300:]))
            return
        for x in callers: x.join(40)
        time.sleep(2.5)
        whole, after = time.monotonic(), cpu()
        c[0].say({"StatisticsRequest": {"0": {"request_id": "s", "action": "Read"}}})
        until = time.monotonic() + 5
        while c[0].page is None and time.monotonic() < until: time.sleep(0.02)
        p.send_signal(signal.SIGTERM)
        code = p.wait(60)
    finally:
        if p.poll() is None: p.kill(); p.wait()
    judge(case, d, c, kinds, started, whole, stalls, code, p.pid, 100 * (after[0] - before[0]) / (after[1] - before[1]))
    if callers:
        again = subprocess.run([DAEMON, "serve", root, "--port", str(http_port), "--control-listen", "127.0.0.1:%d" % control, "--once"],
                               env=dict(env, LD_PRELOAD=""), timeout=60, capture_output=True, text=True)
        opened = re.search(r"shutdown complete at revision (\d+)", again.stdout + again.stderr)
        if again.returncode or not opened:
            bad.append("%s: cannot reopen project: %s" % (case, (again.stdout + again.stderr)[-300:]))
        judge_callers(case, d, c, callers, int(opened.group(1)) if opened else None)


def show_rows(client):
    page = json.loads(client.page) if client.page else {}
    rows = {}
    def walk(v):
        if isinstance(v, dict):
            if str(v.get("metric", "")).startswith("show."): rows[v["metric"]] = v.get("value")
            for x in v.values(): walk(x)
        elif isinstance(v, list):
            for x in v: walk(x)
    walk(page)
    return rows


def judge_callers(case, d, c, callers, reopened):
    rows = show_rows(c[0])
    for x in callers:
        if x.is_alive() or x.failure is not None or not x.took:
            bad.append("%s: unfinished %s caller: %s" % (case, x.kind, x.failure or "no complete run"))
            continue
        print("   vMix %-4s caller %s, one answer after p50 %.1f p99 %.1f worst %.1f ms %s" % (x.kind, dict(x.words), rank(x.took, .5) / 1000, rank(x.took, .99) / 1000, max(x.took) / 1000, x.odd[:2]))
    required = ("show.answers_held", "show.answers_unknown", "show.answer_hold_max")
    if any(rows.get(k) is None for k in required): bad.append("%s: missing journal counters: %s" % (case, rows)); return
    held, unknown, longest = rows["show.answers_held"], rows["show.answers_unknown"], rows["show.answer_hold_max"] / 1000
    print("HOLDS %s: %d timed journal polls, longest %d us; %d answers with outcome unknown" % (case, held, rows["show.answer_hold_max"], unknown))
    if longest > HOLD_MS: bad.append("%s: an answer held the show for %.1f ms" % (case, longest))
    if unknown != sum(x.words["unknown"] for x in callers): bad.append("%s: the daemon counts %d unknown outcomes, the callers were told %s" % (case, unknown, [dict(x.words) for x in callers]))
    if any(x.words["refused"] for x in callers): bad.append("%s: a call was refused: %s" % (case, [x.odd[:2] for x in callers]))
    end = re.search(r"shutdown complete at revision (\d+)", open(d + "/log").read())
    wanted = sum(x.words["accepted"] for x in c) + sum(x.words["accepted"] + x.words["unknown"] for x in callers)
    print("   %d commands accepted or left unknown, shutdown revision %s, reopened at %s" % (wanted, end and end.group(1), reopened))
    if not end or int(end.group(1)) != wanted or reopened != wanted:
        bad.append("%s: %d commands accepted or left unknown, shutdown revision %s, reopened at %s" % (case, wanted, end and end.group(1), reopened))


def judge(case, d, c, kinds, started, whole, stalls, code, pid, stolen):
    disk, edits = case.split(":")[0], float(case.split(":")[1])
    faults, plain = [], disk == "healthy" or disk.startswith("even")
    said = open(d + "/log").read()
    a, b = int(started * 1e9), int(whole * 1e9)
    ticks = [dict((k, int(v)) for k, v in re.findall(r"(\w+)=(\d+)", l)) for l in said.splitlines() if l.startswith("TICK")]
    wakes = [dict((k, int(v)) for k, v in re.findall(r"(\w+)=(\d+)", l)) for l in said.splitlines() if l.startswith("WAKE")]
    ticks, wakes = [t for t in ticks if a <= t["at"] <= b], [t for t in wakes if a <= t["at"] <= b]
    calls = [l.split(" ", 4) for l in open(d + "/calls")]
    calls = [(o, int(t), int(f), int(u), path.strip()) for o, t, f, u, path in calls if a <= int(f) <= b]
    print("== %s: exit %s, answers %s, gone %s" % (case, code, dict(sum((x.words for x in c), collections.Counter())), [x.gone for x in c if x.gone and "hung" not in x.gone]))
    if code: faults.append("%s: daemon exited %s" % (case, code))
    rows = show_rows(c[0])
    required = ("show.skipped", "show.late", "show.gap_max", "show.work_p99", "show.budget")
    if any(rows.get(k) is None for k in required):
        faults.append("%s: missing release frame counters: %s" % (case, rows))
    else:
        print("   frames skipped %d, late %d; longest gap in the last minute %.2f ms, work p99 %.2f ms, budget %.2f ms" %
              (rows["show.skipped"], rows["show.late"], rows["show.gap_max"] / 1000, rows["show.work_p99"] / 1000, rows["show.budget"] / 1000))
        if disk in ("sync", "blink", "all") and rows["show.skipped"]:
            faults.append("%s: the daemon skipped %d frames" % (case, rows["show.skipped"]))
    if disk in ("sync", "blink", "all") and len(case.split(":")) == 4 and float(case.split(":")[3]):
        # Reject a missing shim or a run too short to reach the first stall.
        # A call must have started in an injected window and waited at least
        # half that window, allowing for the caller's phase within a frame.
        hit = sum(any(path.startswith("/s.freemix") and (op == "sync" or disk == "all" and op != "open")
                      and start <= at / 1e9 < end and us >= (end - start) * 500_000
                      for op, _, at, us, path in calls) for start, end in stalls)
        print("   project stalls observed %d of %d scheduled" % (hit, len(stalls)))
        if not hit: faults.append("%s: no project write encountered an injected stall" % case)
    ms = lambda xs: "p50 %7.2f  p99 %7.2f  worst %8.2f ms" % tuple(v / 1000 for v in (rank(xs, .5), rank(xs, .99), max(xs, default=float("nan"))))
    if ticks:
        print("   detailed trace: %d ticks" % len(ticks))
        print("   control stage   %s" % ms([t["control"] for t in ticks]))
        print("   wake work       %s   ticks skipped %d, wakes with more than one frame %d" % (ms([w["all"] for w in wakes]), sum(w["skipped"] for w in wakes), sum(w["frames"] > 1 for w in wakes)))
        gaps = [(y["at"] - x["at"]) // 1000 for x, y in zip(wakes, wakes[1:])]
        print("   between frames  %s" % ms(gaps))
    for kind in ("edit", "cut"):
        took = [x.took[k][0] - at for x in c for k, at in x.sent.items() if kinds[k] == kind and k in x.took]
        lost = sum(1 for x in c for k in x.sent if kinds[k] == kind and k not in x.took)
        if took or lost: print("   %-4s to receipt %s   sent %d, no answer %d" % (kind, ms([t * 1e6 for t in took]), len(took) + lost, lost))
    by = collections.defaultdict(list)
    for o, t, f, u, path in calls: by[(t, o, re.sub(r"\.blood-tmp.*|[0-9a-f]{16,}", "*", path))].append(u)
    names = {}
    for (t, o, path), us in sorted(by.items(), key=lambda kv: -sum(kv[1]))[:16]:
        who = "show " if t == pid else "other"
        print("   %s %-6s %-34s %5d calls  %s" % (who, o, path, len(us), ms(us)))
    disk = collections.defaultdict(list)
    for name, us, at in re.findall(r"DISK (\w+) us=(\d+) at=(\d+)", said):
        if a <= int(at) <= b: disk[name].append(int(us))
    for name, us in disk.items(): print("   in all %-22s %5d calls  %s" % (name, len(us), ms(us)))
    for l in said.splitlines():
        if "could not keep up" in l or "frames recorded" in l: print("   " + l)


    own = collections.Counter("%s %s" % (o, re.sub(r"\.blood-tmp.*|[0-9a-f]{16,}", "*", path)) for o, t, f, u, path in calls if t == pid and o != "open" and path.startswith("/s.freemix"))
    if own: faults.append("%s: the show's thread did %s" % (case, dict(own)))
    late = re.findall(r"could not keep up: \d+ pictures repeated, (\d+) of them silent", said)
    if case.split(":")[0] in ("sync", "blink", "all") and any(int(n) for n in late): faults.append("%s: the show skipped %s frames" % (case, "+".join(late)))
    # The daemon keeps 64 commands waiting and refuses the next one. A machine whose own disk stops now and then can fill that
    # for a moment; a queue that is emptied too slowly refuses far more than a few.
    sent, refused = sum(len(x.sent) for x in c), sum(x.words["journal_busy"] for x in c)
    slow = [(f, u, o, path) for o, t, f, u, path in calls if path.startswith("/s.freemix") and u > 100000]
    if refused: print("   refused %d of %d as journal_busy; calls on the project's files over 100 ms: %d" % (refused, sent, len(slow)))
    for f, u, o, path in sorted(slow)[:40] if refused else []: print("      at %7.3f s  %-6s %-40s %8.1f ms" % ((f - a) / 1e9, o, path, u / 1000))
    if any(x.words.keys() - {"accepted", "journal_busy"} or len(x.took) != len(x.sent) for x in c):
        faults.append("%s: missing or unexpected command answers" % case)
    measure_busy = plain and edits > 50 and os.environ.get("SLOW_STRICT_BUSY") != "1"
    if not measure_busy and refused > (sent * 0.05 if slow and not plain else 0):
        faults.append("%s: %d commands were refused as journal_busy" % (case, refused))
    waits = [(x.took[k][0] - at) * 1000 for x in c for k, at in x.sent.items() if k in x.took]
    figures = "%d accepted, %d refused, waits p50 %.1f and at most %.1f ms, the provider took %.2f %% of the machine" % (
        sum(x.words["accepted"] for x in c), refused, rank(waits, .5), max(waits, default=float("nan")), stolen)
    print(("MEASURED %s: " % case if measure_busy else "   ") + figures)
    if plain and edits == 50 and (refused or not waits or max(waits) >= 100): faults.append("%s: %s" % (case, figures))
    bad.extend(faults)


bad = []
for case in CASES: run(case)
for line in bad: print("FAIL " + line)
sys.exit(1 if bad else 0)
