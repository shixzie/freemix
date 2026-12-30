"""The stories of name_turns.sh. Uses FM_BIN and FM_WORK, whose `hosts` is /etc/hosts here."""
import json, os, secrets, signal, socket, subprocess, sys, threading, time, urllib.request

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
OPERATOR, FAR, BESIDE = secrets.token_hex(32), 101, 102
failed = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + ("" if good else " | %s" % str(detail)[:700]), flush=True)
    if not good: failed.append(name)


def lead(*rows):
    """Lets names lead somewhere. The file is written in its place, as a mount shows the file and not its name."""
    with open(WORK + "/hosts", "w") as f: f.write("127.0.0.1 localhost\n" + "".join("%s %s\n" % row for row in rows))


class Sender:
    """An encoder that sends MPEG-TS to whoever calls, on every address of this computer, and notes which one that was."""

    def __init__(self):
        self.calls, self.links, self.door = [], [], socket.create_server(("0.0.0.0", 0)); self.port = self.door.getsockname()[1]
        threading.Thread(target=self.run, daemon=True).start()

    def run(self):
        while True:
            link, _ = self.door.accept()
            self.calls.append(link.getsockname()[0]); self.links.append(link)
            threading.Thread(target=self.send, args=(link,), daemon=True).start()

    def send(self, link):
        piece = 188 * 40; pause = 60 * piece / len(FILM); began = time.monotonic()
        try:
            for i in range(0, len(FILM), piece):
                link.sendall(FILM[i:i + piece]); time.sleep(max(0, began + i / piece * pause - time.monotonic()))
        except OSError: pass

    def hang_up(self):
        for link in self.links:
            try: link.shutdown(socket.SHUT_RDWR)
            except OSError: pass
        self.links = []


class Show:
    """A daemon with one input that gives its server by name, and one beside it that does not."""

    def __init__(self, name, url, beside):
        self.where = WORK + "/" + name; os.makedirs(self.where + "/home")
        subprocess.run([BIN + "/freemix-cli", "new", self.where + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
        path = self.where + "/s.freemix/project.json"; whole = json.load(open(path)); p = whole["project"]
        row0 = p["inputs"][0]; strip0 = next(s for s in p["input_audio_strips"] if s["input"] == row0["id"])
        for n, address in ((FAR, url), (BESIDE, beside)):
            row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
            row.update(id={"value": n}, name="Input %d" % n, kind={"NetworkStream": {"config": {"url": address, "transport": "Auto", "reconnect_attempts": 1000, "reconnect_delay_ms": 500}}})
            strip["input"] = {"value": n}; p["inputs"].append(row); p["input_audio_strips"].append(strip)
        json.dump(whole, open(path, "w"))
        held = [socket.create_server(("127.0.0.1", 0)) for _ in range(2)]; self.http, control = [s.getsockname()[1] for s in held]
        for s in held: s.close()
        env = {"PATH": os.environ["PATH"], "HOME": self.where + "/home", "FREEMIX_OPERATOR_TOKEN": OPERATOR, "FREEMIX_ADMIN_TOKEN": secrets.token_hex(32)}
        self.began = time.monotonic()
        self.daemon = subprocess.Popen([BIN + "/freemixd", "serve", self.where + "/s.freemix", "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % control,
                                        "--allow-network-input", str(FAR), "--allow-network-input", str(BESIDE)], stdin=subprocess.DEVNULL, stdout=open(self.where + "/log", "w"), stderr=subprocess.STDOUT, env=env)

    def row(self, n):
        ask = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        try:
            with urllib.request.urlopen(ask, timeout=5) as r: return next((i for i in json.load(r)["inputs"] if i.get("input", i.get("id")) == n), {})
        except OSError: return {}

    def until(self, seconds, good):
        """Seconds until the input was as `good` wants it, or None."""
        end = time.monotonic() + seconds
        while time.monotonic() < end and self.daemon.poll() is None:
            if good(self.row(FAR)): return time.monotonic() - self.began
            time.sleep(0.05)

    def log(self): return open(self.where + "/log", errors="replace").read()

    def close(self):
        if self.daemon.poll() is None: self.daemon.send_signal(signal.SIGTERM)
        try: self.daemon.wait(60)
        except subprocess.TimeoutExpired: self.daemon.kill()


def plays(row): return row.get("state") == "playing"


subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc=size=320x180:rate=25", "-f", "lavfi", "-i", "sine=r=48000", "-t", "60", "-c:v", "mpeg2video", "-g", "5",
                "-pix_fmt", "yuv420p", "-c:a", "mp2", "-f", "mpegts", WORK + "/film.ts"], check=True)
FILM = open(WORK + "/film.ts", "rb").read()
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as s:
    # Sends nothing: it asks the system which of its addresses it would use.
    try: s.connect(("192.0.2.1", 9)); HERE = s.getsockname()[0]
    except OSError: HERE = "127."
if HERE.startswith(("127.", "169.254.")): print("NEEDS a network address beside 127.0.0.1"); sys.exit(77)
far, beside = Sender(), Sender()
steady = "tcp://%s:%d" % (HERE, beside.port)

lead((HERE, "cam.test"))
show = Show("turned", "tcp://cam.test:%d" % far.port, steady)
try:
    check("a server is found by its name", show.until(30, plays) and far.calls and set(far.calls) == {HERE}, (show.row(FAR), far.calls, show.log()[-400:]))
    lead(("127.0.0.1", "cam.test"))
    far.hang_up(); seen = len(far.calls)
    check("a name that has turned to this computer is refused, and the status says so", show.until(20, lambda r: r.get("fault") == "NameRefused"), (show.row(FAR), show.log()[-400:]))
    time.sleep(5)
    check("nobody was called there", len(far.calls) == seen, far.calls)
    said = show.log().count("leads to this computer or to a link-local address")
    check("the log says it, once, with what to write", said == 1 and "in numbers" in show.log(), (said, show.log()[-600:]))
    lead((HERE, "cam.test"))
    check("it plays again once the name is right", show.until(60, plays) and len(far.calls) > seen and set(far.calls) == {HERE}, (show.row(FAR), far.calls))
finally: show.close()

lead(("192.0.2.77", "two.test"), (HERE, "two.test"))
order = [row[4][0] for row in socket.getaddrinfo("two.test", 1, type=socket.SOCK_STREAM)]
if order[:1] != ["192.0.2.77"]: print("UNTRIED a dead address before a good one: this system gives %s" % order)
else:
    far.calls.clear()
    show = Show("dead-first", "tcp://two.test:%d" % far.port, steady)
    try:
        first = show.until(40, plays)
        check("a dead address makes way for the good one", first and far.calls, (show.row(FAR), far.calls, show.log()[-400:]))
        # FFmpeg gives a silent address up after 5 s. The start of the daemon and the joining come on top.
        print("NOTE with a dead address first the input plays after %.1f s" % (first or 0))
        seen = len(far.calls); far.hang_up(); lost = time.monotonic()
        while len(far.calls) == seen and time.monotonic() - lost < 20: time.sleep(0.02)
        took = time.monotonic() - lost
        check("after that the good one comes first", len(far.calls) > seen and took < 4, "%.1f s" % took)
    finally: show.close()

lead()
show = Show("no-answer", "tcp://nobody.test:%d" % far.port, steady)
try:
    check("a name server that never answers makes the input stalled", show.until(30, lambda r: r.get("fault") == "Stalled"), (show.row(FAR), show.log()[-400:]))
    check("and the input beside it plays on", plays(show.row(BESIDE)), show.row(BESIDE))
finally: show.close()
print("name_turns: %d failed" % len(failed))
sys.exit(1 if failed else 0)
