"""See ceiling_live.sh."""
import array, atexit, glob, json, math, os, signal, socket, subprocess, sys, time, wave

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
RATE, MS = 48000, 48


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % (detail,) if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


db = lambda v: 20 * math.log10(max(v, 1e-6))


def cli(*args):
    return subprocess.run([BIN + "/freemix-cli", *args], capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR), timeout=60)


def samples(path):
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-f", "f32le", "-ac", "2", "-ar", str(RATE), "-"], capture_output=True, check=True).stdout
    return array.array("f", raw)[0::2]


def quarter_peak(x, start, seconds):
    """The true peak of a tone at a quarter of the rate: two neighbours are a quarter turn apart, so they give its size exactly.
    A meter would also hear the edges of a piece that is cut out of a tone."""
    first, size = round(start * RATE), round(seconds * RATE)
    part = x[first:first + size]
    check("%.1f s of sound from %.1f s" % (seconds, start), len(part) == size, "" if len(part) == size else "%d samples of %d" % (len(part), size))
    return db(max(math.hypot(a, b) for a, b in zip(part, part[1:])))


class Show:
    """A daemon that records and streams one sound."""

    def __init__(self, name, sound, ceilings):
        self.calls = 0
        self.name, self.root = name, "%s/%s" % (WORK, name)
        os.makedirs(self.root + "/out")
        self.path = self.root + "/show.freemix"
        subprocess.run([BIN + "/freemix-cli", "new", self.path], check=True, stdout=subprocess.DEVNULL)
        os.makedirs(self.path + "/assets")
        x = array.array("h")
        for i in range(RATE * 90):
            v = round(sound(i) * 32767)
            x.append(v)
            x.append(v)
        with wave.open(self.path + "/assets/tone.wav", "wb") as w:
            w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE); w.writeframes(x.tobytes())
        with open(self.path + "/project.json") as f:
            whole = json.load(f)
        p = whole["project"]
        if ceilings is None:
            del p["output_ceilings"]
        next(i for i in p["inputs"] if i["id"]["value"] == 1)["kind"] = {"Media": {"asset_uri": "asset://tone.wav"}}
        p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
        p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
        p["stream_targets"] = [{"id": 1, "name": "Disk", "protocol": "Hls", "endpoint": "hls://%s/out/hls" % self.root, "output": {"value": 1}, "startup": "ReconcileDesiredState", "running": True}]
        with open(self.path + "/project.json", "w") as f:
            json.dump(whole, f)
        held = []
        for _ in range(2):
            s = socket.socket(); s.bind(("127.0.0.1", 0)); held.append(s)
        self.http, self.control = [s.getsockname()[1] for s in held]
        for s in held:
            s.close()
        log = open(self.root + "/log", "w")
        self.daemon = subprocess.Popen([BIN + "/freemixd", "serve", self.path, "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control, "--native-media", "--allow-stream", "1",
                                        "--record-program", self.root + "/out/take.mp4", "--record-wav", "--record-on-start"], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                                       env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
        # A check that fails ends this script at once. Its daemon must not go on.
        atexit.register(lambda d=self.daemon: d.poll() is None and d.kill())
        self.project = ""
        end = time.monotonic() + 60
        while time.monotonic() < end and (not self.project or self.recorded() < 3):
            time.sleep(0.5)
            if self.daemon.poll() is not None:
                break
            r = cli("agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % self.control)
            if r.returncode == 0:
                self.project = json.loads(r.stdout)["project"]
        check("%s: the daemon records" % name, self.project and self.recorded() >= 3, "" if self.project else open(self.root + "/log").read()[-600:])

    def rows(self):
        import urllib.request
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        try:
            return json.load(urllib.request.urlopen(q, timeout=10))["destinations"]
        except OSError:
            return []

    def row(self, recorder):
        return next((o for o in self.rows() if (o["kind"] == "recorder") == recorder), {})

    def recorded(self):
        return self.row(True).get("samples", 0) / RATE

    def settle(self, seconds=2.5):
        """Lets the recording grow by so much."""
        goal, end = self.recorded() + seconds, time.monotonic() + 60
        while self.recorded() < goal and time.monotonic() < end:
            time.sleep(0.1)
        check("%s: the recording goes on" % self.name, self.recorded() >= goal)
        return self.recorded()

    def remote(self, *words):
        r = cli("remote", "127.0.0.1:%d" % self.control, *words)
        check("%s: remote %s" % (self.name, " ".join(words)), r.returncode == 0, (r.stderr or r.stdout).strip()[-200:])
        return r.stdout

    def agent(self, method, args):
        for _ in range(5):                      # a revision may pass between the read and the call
            show = json.loads(self.call("show.get", {}).stdout)
            if method.endswith(".get"):
                r = self.call(method, args)
            else:
                self.calls += 1
                guards = dict(project=show["project"], log=show["log"], revision=show["revision"], retryKey="live-%d" % self.calls)
                r = self.call(method, dict(args, **guards), "--grant", "audio" if method.startswith("mixer.") else "edit")
            if r.returncode == 0:
                break
        check("%s: agent %s" % (self.name, method), r.returncode == 0, r.stderr.strip()[-300:])
        return json.loads(r.stdout)

    def call(self, method, args, *more):
        return cli("agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % self.control, "--project", self.project, *more)

    def close(self):
        self.daemon.send_signal(signal.SIGTERM)
        code = self.daemon.wait(60)
        check("%s: the daemon ends cleanly" % self.name, code == 0, "" if code == 0 else open(self.root + "/log").read()[-600:])
        wavs = glob.glob(self.root + "/out/*.wav")
        lists = glob.glob(self.root + "/out/hls/**/*.m3u8", recursive=True)
        check("%s: one take and one stream" % self.name, len(wavs) == 1 and lists, (wavs, lists))
        return wavs[0], min(lists, key=len)


def levels(path):
    """The peak of every millisecond in dB, where the tone runs. It repeats every millisecond, so this is its gain."""
    x = samples(path)
    out = [max(abs(v) for v in x[i:i + MS]) for i in range(0, len(x) - MS, MS)]
    first = next(i for i, v in enumerate(out) if v > 0.1) + 200
    return [db(v) for v in out[first:-300]]


def pieces(found):
    """The stretches of sound. On a machine that cannot keep up the show has silent gaps, which say nothing about a gain."""
    out, part = [], []
    for v in found + [-120.0]:
        if v > -60:
            part.append(v)
            continue
        if len(part) > 4:
            out.append(part[2:-2])              # a gap may begin and end within a millisecond
        part = []
    return out


def plateaus(found):
    """The levels at which it stays for a second or more of sound, one after another."""
    x, out, i = [v for part in pieces(found) for v in part], [], 0
    while i + 1000 < len(x):
        part = x[i:i + 1000]
        if max(part) - min(part) < 0.15:
            level = sorted(part)[500]
            if not out or abs(out[-1] - level) > 0.3:
                out.append(level)
        i += 100
    return out


def glides(found):
    """The changes of more than 2 dB that no gap interrupts: a quarter of a second of sound around each."""
    count = 0
    for part in pieces(found):
        i = 0
        while i + 400 < len(part):
            if abs(part[i + 400] - part[i]) > 2:
                count, i = count + 1, i + 1000
            else:
                i += 20
    return count


def near(found, want, by):
    return len(found) == len(want) and all(abs(a - b) <= by for a, b in zip(found, want))


for n in range(1, int(os.environ.get("FM_RUNS", "3")) + 1):
    print("--- run %d" % n)
    FULL = db(0.99)
    # A project from before the ceilings: none for either output.
    show = Show("air-%d" % n, lambda i: 0.99 * math.sin(2 * math.pi * i / 48 + 0.3), None)
    check("%s: an older project starts without a ceiling" % show.name, "ceiling_millidb" not in show.row(True) and "ceiling_millidb" not in show.row(False), show.row(True).get("ceiling_millidb"))
    show.remote("mixer", "ceiling", "recording", "-12")
    show.settle()
    check("%s: the daemon says the new ceiling of the recording alone" % show.name, show.row(True).get("ceiling_millidb") == -12000 and "ceiling_millidb" not in show.row(False), (show.row(True).get("ceiling_millidb"), show.row(False).get("ceiling_millidb")))
    show.agent("mixer.ceiling_set", {"output": "recording", "number": "1", "ceiling_millidb": -3000})
    show.settle()
    show.agent("mixer.ceiling_set", {"output": "stream", "ceiling_millidb": -9000})
    show.settle()
    show.agent("mixer.ceiling_follow", {"output": "recording", "number": "1"})
    show.settle()
    text = show.remote("mixer", "list")
    check("%s: mixer list tells the ceilings" % show.name, "ceiling stream=-9.000 dBTP" in text and "ceiling recording=-12.000 dBTP" in text and "recording:1" not in text)
    rows = show.agent("mixer.get", {})
    rows = rows.get("ceilings") or rows.get("data", {}).get("ceilings")
    check("%s: and an agent reads the same" % show.name, [r["ceiling_millidb"] for r in rows] == [-9000, -12000, None, None, None, None], rows)
    show.agent("mixer.ceiling_off", {"output": "recording"})
    show.settle(3.5)
    wav, hls = show.close()
    found = levels(wav)
    got = plateaus(found)
    check("%s: the recording goes from none to -12, -3, -12 dBTP and back to none" % show.name, near(got, [FULL, -12, -3, -12, FULL], 0.2), ["%.2f" % v for v in got])
    lost = sum(v <= -60 for v in found)
    print("info %s: %d of %d ms without sound" % (show.name, lost, len(found)))
    check("%s: at least two of the four changes are in unbroken sound, else this machine is too slow to judge" % show.name, glides(found) >= 2, glides(found))
    steps = [abs(b - a) for part in pieces(found) for a, b in zip(part, part[1:])]
    check("%s: without a step: never 0.6 dB in a millisecond" % show.name, max(steps) < 0.6, "%.2f dB" % max(steps))
    # AAC moves peaks a little.
    got = plateaus(levels(hls))
    check("%s: the stream only follows its own change" % show.name, near(got, [FULL, -9], 0.5), ["%.2f" % v for v in got])
    r = cli("output-ceiling", show.path)
    check("%s: the closed project kept them" % show.name, "stream=-9.000 dBTP\nrecording=off\n" in r.stdout, r.stdout)

    # The peaks of this tone lie between its samples, which are 3 dB lower.
    show = Show("master-%d" % n, lambda i: 0.99 * math.sin(math.pi / 2 * i + math.pi / 4), True)
    show.remote("mixer", "ceiling", "recording", "off")
    rack = show.agent("dsp.get", {"bus": "master"})
    rack = rack.get("data", rack)
    args = {"bus": "master", "generation": rack["generation"], "fingerprint": rack["fingerprint"], "enabled": True, "ceilingMillidb": -3000, "releaseUs": 100000}
    show.agent("dsp.setLimiter", args)
    show.settle(1.5)
    one = show.settle(3)
    rack = show.agent("dsp.get", {"bus": "master"})
    rack = rack.get("data", rack)
    check("%s: the limiter is as it always was" % show.name, rack["rack"]["limiter"]["truePeak"] is False)
    show.agent("dsp.setLimiter", dict(args, fingerprint=rack["fingerprint"], truePeak=True))
    show.settle(4.5)
    wav, _ = show.close()
    x = samples(wav)
    # The status does not count the silence that a recorder which cannot keep up fills in, so the file runs ahead of it. What was
    # counted before the change lies before it in the file all the same, and the change is looked for from the end.
    before, after = quarter_peak(x, one - 2.5, 2), quarter_peak(x, len(x) / RATE - 2, 1.9)
    check("%s: Master's limiter at -3 dB lets the peaks between the samples pass until true peak is on" % show.name, abs(before - FULL) < 0.1 and -3.4 < after <= -3.0, "%.2f and %.2f dBTP" % (before, after))
print("PASS ceiling_live")
