"""See live_lan.sh.

A figure of the daemon is the average of the last `window_ms`. Each is compared with what the client received in the same
time, and then the averages of all samples. The clients count body bytes, as the daemon does. Allowed: 6 % for a client
that keeps up and for the sum of all, 15 % for the slow one, whose segment is still on its way when the daemon has given
it to the system."""
import http.client, json, os, re, signal, socket, subprocess, sys, threading, time

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
SECONDS = int(os.environ.get("FM_SECONDS", "40"))
PLACES = 4
SLOW = 0.45                                     # of the stream's own rate
stop = threading.Event()


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


def cli(*args):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR)
    return subprocess.run([BIN + "/freemix-cli", *args], capture_output=True, text=True, env=env, timeout=60)


class Viewer(threading.Thread):
    """A browser's part in it: a cookie, the playlist twice a second, each new segment once, on a host of its own."""

    def __init__(self, number, pace=None):
        super().__init__(daemon=True)
        self.address, self.pace, self.cookie = "127.0.1.%d" % number, pace, ""
        self.got, self.total, self.pieces, self.faults, self.leave = [(time.monotonic(), 0)], 0, [], [], threading.Event()

    def ask(self, method, path, body=None):
        c = http.client.HTTPConnection("127.0.0.1", LAN, timeout=20, source_address=(self.address, 0))
        try:
            c.request(method, path, body, {"Cookie": self.cookie} if self.cookie else {})
            r = c.getresponse()
            began, size, out = time.monotonic(), 0, []
            while True:
                part = r.read(16384)
                if not part:
                    break
                out.append(part)
                size += len(part)
                if path.startswith("/live/") and r.status == 200:
                    self.total += len(part)
                    self.got.append((time.monotonic(), self.total))
                if self.pace and path.endswith(".m4s"):
                    time.sleep(max(0, began + size / self.pace() - time.monotonic()))
            return r.status, b"".join(out), r.headers
        finally:
            c.close()

    def join(self):
        status, body, headers = self.ask("POST", "/v1/live/session", "pin=")
        if status == 204:
            self.cookie = headers["Set-Cookie"].split(";")[0]
        return status, body

    def run(self):
        while not stop.is_set() and not self.leave.wait(0.5):
            try:
                status, body, _ = self.ask("GET", "/live/index.m3u8")
                if status != 200:
                    self.faults.append("playlist %d" % status)
                    continue
                rows = [r for r in body.decode().split("\n") if r.startswith("seg-")]
                fresh = [r for r in rows if not self.pieces or r > self.pieces[-1]]
                # Who falls behind goes on with the newest, as a live player does.
                for leaf in fresh[-1:] if self.pace or not self.pieces else fresh:
                    status = self.ask("GET", "/live/" + leaf)[0]
                    if status == 200:
                        self.pieces.append(leaf)
                    else:
                        self.faults.append("%s %d" % (leaf, status))
            except (OSError, http.client.HTTPException) as e:
                self.faults.append(repr(e))

    def at(self, moment):
        """Bytes received up to then."""
        rows, low, high = self.got, 0, len(self.got)
        while low + 1 < high:
            mid = (low + high) // 2
            if rows[mid][0] <= moment:
                low = mid
            else:
                high = mid
        return rows[low][1] if rows[low][0] <= moment else 0

    def kbps(self, begin, end):
        return (self.at(end) - self.at(begin)) * 8 / 1000 / (end - begin)

    def skipped(self):
        n = [int(p[4:-4]) for p in self.pieces]
        return sum(b - a - 1 for a, b in zip(n, n[1:]))


def status():
    """The line of the command, and the viewers' lines by number."""
    began = time.monotonic()
    r = cli("remote", "127.0.0.1:%d" % CONTROL, "live-lan", "status")
    if r.returncode != 0:
        return began, {}, {}, r.stderr
    line, rows = {}, {}
    for text in r.stdout.splitlines():
        pairs = dict(re.findall(r"(\w+)=(\S+)", text))
        m = re.match(r"live-lan viewer (\d+) ", text)
        if m:
            rows[int(m[1])] = {k: int(v) for k, v in pairs.items()}
        elif text.startswith("live-lan "):
            line = pairs
    return time.monotonic(), line, rows, r.stdout


def wait(what, seconds, ready):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        last = status()
        if ready(last):
            return last
        time.sleep(0.5)
    check(what, False, last[3][-400:] + open(WORK + "/log").read()[-600:])


bundle = WORK + "/show.freemix"
subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
os.makedirs(bundle + "/assets")
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=640x360:r=30:d=%d,noise=alls=40:allf=t" % (SECONDS + 150), "-c:v", "libx264", "-preset", "ultrafast",
                "-pix_fmt", "yuv420p", "-b:v", "6M", bundle + "/assets/noise.mp4"], check=True)
with open(bundle + "/project.json") as f:
    whole = json.load(f)
p = whole["project"]
next(i for i in p["inputs"] if i["id"]["value"] == 1)["kind"] = {"Media": {"asset_uri": "asset://noise.mp4"}}
p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
p["settings"]["video"]["dims"] = {"width": 640, "height": 360}
p["live_lan"] = {"enabled": True, "source": None, "max_viewers": PLACES, "pin": None}
with open(bundle + "/project.json", "w") as f:
    json.dump(whole, f)
held = [socket.socket() for _ in range(3)]
for s in held:
    s.bind(("127.0.0.1", 0))
HTTP, CONTROL, LAN = [s.getsockname()[1] for s in held]
for s in held:
    s.close()
log = open(WORK + "/log", "w")
daemon = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL, "--native-media", "--live-lan-listen", "127.0.0.1:%d" % LAN],
                          stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
try:
    _, line, rows, text = wait("LiveLAN goes live", 90, lambda s: s[1].get("state") == "live")
    check("while it is live, status has the measured and the calculated figures", {"sent_kbps", "window_ms", "planned_seat_kbps", "planned_full_kbps", "turned_away"} <= set(line), text.strip()[-300:])
    seat = int(line["planned_seat_kbps"])
    check("a full house is calculated from the encoder's rates", seat == 4128 and int(line["planned_full_kbps"]) == seat * PLACES, (seat, line["planned_full_kbps"]))
    check("nobody watches and nothing is sent", line["viewers"] == "0" and line["sent_kbps"] == "0" and not rows, text.strip()[-300:])

    first, second = Viewer(1), Viewer(2)
    rate = lambda: max(20000, SLOW * first.kbps(max(first.got[0][0], time.monotonic() - 10), time.monotonic()) * 125)
    slow = Viewer(3, rate)
    for v in (first, second):
        check("a viewer joins", v.join()[0] == 204)
        v.start()
    time.sleep(6)
    check("a viewer joins", slow.join()[0] == 204)
    slow.start()
    time.sleep(14)
    everyone = {1: first, 2: second, 3: slow}
    samples, saw = [], ""
    end = time.monotonic() + SECONDS
    while time.monotonic() < end:
        now, line, rows, text = status()
        saw += text
        if set(rows) == set(everyone) and int(line["window_ms"]) > 0:
            samples.append((now, int(line["window_ms"]) / 1000, int(line["sent_kbps"]), rows))
        time.sleep(0.7)
    check("three viewers are listed by number", len(samples) >= SECONDS / 4, "%d samples; %s" % (len(samples), text.strip()[-300:]))
    mean = lambda values: sum(values) / len(values)
    lines = [("viewer %d%s" % (n, ", slow" if v is slow else ""), 0.15 if v is slow else 0.06, mean([s[3][n]["sent_kbps"] for s in samples]), mean([v.kbps(s[0] - s[1], s[0]) for s in samples]))
             for n, v in everyone.items()]
    lines.append(("all together", 0.06, mean([s[2] for s in samples]), sum(l[3] for l in lines)))
    for name, by, said, received in lines:
        print("     %-15s the daemon says %6.0f kbit/s, received %6.0f, %+.1f %%" % (name, said, received, (said / received - 1) * 100 if received else 0), flush=True)
    for name, by, said, received in lines:
        check("%s: within %d %% of what was received" % (name, by * 100), received > 300 and abs(said / received - 1) <= by, "%.0f and %.0f kbit/s" % (said, received))
    check("the slow one is told apart", lines[2][2] < 0.7 * lines[0][2], "%.0f and %.0f kbit/s" % (lines[2][2], lines[0][2]))
    # The slow one may have asked for one more between the two looks.
    before = slow.skipped()
    _, _, rows, _ = status()
    time.sleep(3)
    after = slow.skipped()
    check("segments that the slow one jumped over are counted", before > 5 and before <= rows[3]["skipped"] <= after + 3, (before, rows[3]["skipped"], after))
    check("nobody else jumped over more than it did", all(rows[n]["skipped"] <= everyone[n].skipped() + 1 for n in (1, 2)), [(rows[n]["skipped"], everyone[n].skipped()) for n in (1, 2)])

    fourth = Viewer(4)
    check("the last place is taken", fourth.join()[0] == 204)
    fourth.start()
    wait("four viewers", 20, lambda s: len(s[2]) == PLACES)
    for v in (Viewer(5), Viewer(5), Viewer(6)):
        got = v.join()
        check("the next is told that the house is full", got == (503, b"full"), got)
    _, line, rows, text = wait("those who were turned away are counted, each address once", 10, lambda s: s[1].get("turned_away") == "2")
    check("those who were turned away are counted, each address once", True, "turned_away=2, though one asked twice")
    fourth.leave.set()
    _, line, rows, text = wait("who left is off the list", 30, lambda s: 4 not in s[2])
    check("who left is off the list", set(rows) == {1, 2, 3}, sorted(rows))
    again = Viewer(7)
    check("the free place goes to the next, who gets a number of its own", again.join()[0] == 204)
    again.start()
    _, _, rows, text = wait("a fifth number", 20, lambda s: 5 in s[2])
    saw += text

    project = json.loads(cli("agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % CONTROL).stdout)["project"]
    r = cli("agent", "call", "outputs.get", "{}", "--control", "127.0.0.1:%d" % CONTROL, "--project", project)
    check("an agent reads the same", r.returncode == 0 and len(json.loads(r.stdout)["liveLan"]["load"]["viewers"]) == PLACES, (r.stdout + r.stderr)[-400:])
    saw += r.stdout
    check("the viewers had no trouble", sum(len(v.faults) for v in (first, second, slow)) <= 3, first.faults[:2] + second.faults[:2] + slow.faults[:2])
finally:
    stop.set()
    daemon.send_signal(signal.SIGTERM)
    try:
        code = daemon.wait(60)
    except subprocess.TimeoutExpired:
        daemon.kill()
        code = "killed"
check("the daemon ends cleanly", code == 0, code)
log.close()
said = saw + open(WORK + "/log").read()
secrets = [v.cookie.split("=")[1] for v in (first, second, slow, fourth, again)]
check("no status, answer or log line has a viewer's address or cookie", "127.0.1." not in said and not any(s in said for s in secrets))
print("live_lan: all checks passed")
