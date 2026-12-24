"""The runs behind slow_disk.sh. Linux only.

usage: slow_disk.py DAEMON SHIM WORK SECONDS CASE...     CASE = healthy|sync|all|recsync|recall : edits per second : cuts per second

`sync` holds every sync of the project's files for 2 s, once every 5 s. `all` also holds writes, renames and creating
files. `recsync` and `recall` do the same to the folder of the recording instead of the project. Each run records Program. What a preload cannot model: a kernel that stalls inside other calls (reads, stat,
memory reclaim), a slow device under the recording, and the order in which a real disk loses what was not synced.
"""
import collections, json, mmap, os, re, secrets, shutil, signal, socket, struct, subprocess, sys, threading, time, urllib.request

DAEMON, SHIM, WORK, SECONDS, CASES = sys.argv[1], sys.argv[2], sys.argv[3], float(sys.argv[4]), sys.argv[5:]
FPS, STALL, EVERY = 30, 2.0, 5.0
KEY = secrets.token_hex(32)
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
        self.ready = threading.Event()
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
                if b"ommandResult" not in raw[:80] and b"command_result" not in raw[:80]: continue
                m = re.search(rb'"id":"([^"]+)"', raw)
                if not m or m.group(1) not in self.sent: continue
                good = b"Accepted" in raw or b'"accepted"' in raw
                self.words["accepted" if good else re.search(rb'"code":"([^"]*)"', raw).group(1).decode()] += 1
                self.took[m.group(1)] = (at, good)

    def command(self, payload):
        n = secrets.token_hex(8)
        self.sent[n.encode()] = time.monotonic()
        if self.gone:
            print("DAEMON SAID", "\n".join(l[:300] for l in open(self.log).read().splitlines() if l[:4] not in ("TICK", "WAKE", "DISK"))[-1800:])
            print("LAST LINES", "\n".join(repr(l[:300]) for l in self.last))
            raise SystemExit("FAIL the session ended: %s, sent %s, daemon: %s, after %s" % (self.gone, self.mine[-2:], "|".join(l for l in open(self.log).read().splitlines() if l[:4] not in ("TICK", "WAKE", "DISK"))[-900:], [l[:160] for l in self.last]))
        self.say({"Command": {"0": {"protocol": VERSION, "id": n, "idempotency_key": n, "payload": payload, "expected_revision": None, "deadline_ms": None}}})


def run(case):
    disk, edits, cuts = case.split(":")
    edits, cuts = float(edits), float(cuts)
    d = "%s/%s" % (WORK, case.replace(":", "-"))
    shutil.rmtree(d, ignore_errors=True)
    os.makedirs(d + "/home", 0o700); os.mkdir(d + "/rec")
    root = d + "/s.freemix"
    with open(d + "/gate", "wb") as f: f.write(bytes(16))
    f = open(d + "/gate", "r+b")
    gate = mmap.mmap(f.fileno(), 16)
    http, control = ports(2)
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32), FREEMIX_VIEWER_TOKEN=secrets.token_hex(32), FREEMIX_ADMIN_TOKEN=KEY)
    subprocess.run([DAEMON, "serve", root, "--port", str(http), "--control-listen", "127.0.0.1:%d" % control, "--once"], env=env, check=True, timeout=30, stdout=subprocess.DEVNULL, stderr=open(d + "/warm", "w"))
    env.update(LD_PRELOAD=SHIM, SLOW_ROOT=d + "/rec" if disk.startswith("rec") else root, SLOW_SEE=d, SLOW_GATE=d + "/gate", SLOW_LOG=d + "/calls")
    log = open(d + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", root, "--port", str(http), "--control-listen", "127.0.0.1:%d" % control, "--native-media",
                          "--record-program", d + "/rec/a.mp4", "--record-on-start"], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    try:
        end = time.time() + 30
        while True:
            try: c = [Client(control, d + "/log") for _ in range(4)]; break
            except OSError:
                if time.time() > end or p.poll() is not None: raise SystemExit("FAIL the daemon does not start: " + open(d + "/log").read()[-800:])
                time.sleep(0.1)
        time.sleep(3)
        started = time.monotonic()
        stop = started + SECONDS
        due = []
        if edits: due += [(started + i / edits, "edit", i) for i in range(int(SECONDS * edits))]
        if cuts: due += [(started + (i + 0.37) / cuts, "cut", i) for i in range(int(SECONDS * cuts))]
        kinds, stalls, next_stall = {}, [], started + 2
        for at, kind, i in sorted(due) + [(stop, "", 0)]:
            while time.monotonic() < at or (kind == "" and time.monotonic() < stop):
                if disk != "healthy" and time.monotonic() >= next_stall and next_stall + STALL < stop:
                    gate[8:16] = struct.pack("=Q", 1 if disk.endswith("sync") else 2)
                    gate[0:8] = struct.pack("=Q", int((next_stall + STALL) * 1e9))
                    stalls.append((next_stall, next_stall + STALL)); next_stall += EVERY
                time.sleep(max(0, min(0.002, at - time.monotonic())))
            if not kind: break
            who = c[0] if kind == "cut" else c[1 + i % 3]
            who.command("Cut" if kind == "cut" else {"RenameInput": {"input": 1 + i % 2, "name": "name %d" % i}})
            kinds[list(who.sent)[-1]] = kind
        time.sleep(2.5)
        whole = time.monotonic()
        p.send_signal(signal.SIGTERM)
        code = p.wait(60)
    finally:
        if p.poll() is None: p.kill(); p.wait()
    judge(case, d, c, kinds, started, whole, stalls, code, p.pid)


def judge(case, d, c, kinds, started, whole, stalls, code, pid):
    said = open(d + "/log").read()
    a, b = int(started * 1e9), int(whole * 1e9)
    ticks = [dict((k, int(v)) for k, v in re.findall(r"(\w+)=(\d+)", l)) for l in said.splitlines() if l.startswith("TICK")]
    wakes = [dict((k, int(v)) for k, v in re.findall(r"(\w+)=(\d+)", l)) for l in said.splitlines() if l.startswith("WAKE")]
    ticks, wakes = [t for t in ticks if a <= t["at"] <= b], [t for t in wakes if a <= t["at"] <= b]
    calls = [l.split(" ", 4) for l in open(d + "/calls")]
    calls = [(o, int(t), int(f), int(u), path.strip()) for o, t, f, u, path in calls if a <= int(f) <= b]
    print("== %s: exit %s, %d ticks, answers %s, gone %s" % (case, code, len(ticks), dict(sum((x.words for x in c), collections.Counter())), [x.gone for x in c if x.gone and "hung" not in x.gone]))
    ms = lambda xs: "p50 %7.2f  p99 %7.2f  worst %8.2f ms" % tuple(v / 1000 for v in (rank(xs, .5), rank(xs, .99), max(xs, default=float("nan"))))
    if ticks:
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


for case in CASES: run(case)
