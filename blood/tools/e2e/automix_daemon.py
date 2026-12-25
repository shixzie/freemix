"""See automix_daemon.sh."""
import array, cmath, copy, glob, json, math, os, random, signal, socket, subprocess, sys, time, wave

BIN, WORK, OPERATOR, VIEWER = (os.environ[k] for k in ("FM_BIN", "FM_WORK", "OPERATOR", "VIEWER"))
RATE, FIRST, LEAD = 48000, 50, 6.0
PILOTS = [17000, 18000, 19000, 20000]   # Hz; the speech ends at 14 kHz
PILOT, ROOM, OPEN = 10 ** (-56 / 20), 10 ** (-62 / 20), -50.0
STEP, SPAN = 240, 480                   # a gain every 5 ms, from 10 ms of sound
# (talker, when his words begin, in seconds after the lead). 1 to 4 in turn without a pause between them, then 3 s of
# room, then two and three at once, then room again.
LENGTH = [5.24, 3.55, 5.02, 7.80]
TURNS = [(0, 0.0), (1, 5.24), (2, 8.79), (3, 13.81), (0, 24.7), (1, 26.2), (2, 31.0), (3, 33.0), (0, 34.5), (1, 44.0)]
END = 51.0


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | %s" % detail if detail != "" else ""), flush=True)
    if not good:
        sys.exit(1)


db = lambda v: 20 * math.log10(max(v, 1e-6))


def cli(*args):
    env = dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR)
    return subprocess.run([BIN + "/freemix-cli", *args], capture_output=True, text=True, env=env, timeout=60)


def microphones(folder):
    """The four microphones, and when each talker is louder than the threshold, in 10 ms pieces."""
    rnd, starts = random.Random(5), []
    for k in range(4):
        raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", "tools/e2e/speech/talker%d.opus" % (k + 1), "-af", ",".join(["lowpass=f=13000"] * 6), "-f", "f32le", "-ac", "1", "-ar", str(RATE), "-"],
                             capture_output=True, check=True).stdout
        words = array.array("f", raw)
        n = int((LEAD + END) * RATE)
        speech = array.array("f", bytes(4 * n))
        for who, at in TURNS:
            if who == k:
                a = int((LEAD + at) * RATE)
                part = words[:min(int(LENGTH[k] * RATE), n - a)]
                speech[a:a + len(part)] = part
        # A talker begins where he passes the threshold after 0.3 s below it.
        piece, quiet = RATE // 100, 0
        for i in range(0, n - piece, piece):
            loud = db(math.sqrt(sum(v * v for v in speech[i:i + piece]) / piece)) > OPEN
            if loud and quiet >= 30:
                starts.append((i / RATE, k))
            quiet = 0 if loud else quiet + 1
        low, lower, out = 0.0, 0.0, array.array("h")
        turn = 2 * math.pi * PILOTS[k] / RATE
        for i in range(n):
            # Room noise, mostly below 1 kHz. Neither it nor the words reach the tones.
            low += (rnd.gauss(0, 1) - low) * 0.15
            lower += (low - lower) * 0.15
            v = speech[i] + ROOM * 5 * lower
            if i >= RATE:                             # the tones begin together after 1 s: that is the mark
                v += PILOT * math.sin(turn * i)
            s = max(-32768, min(32767, round(v * 32767)))
            out.append(s)
            out.append(s)
        with wave.open("%s/mic%d.wav" % (folder, k + 1), "wb") as w:
            w.setnchannels(2); w.setsampwidth(2); w.setframerate(RATE); w.writeframes(out.tobytes())
    return sorted(starts)


def gains(path):
    """The four tones' levels over the recording, relative to what the microphones carry."""
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-f", "f32le", "-ac", "2", "-"], capture_output=True, check=True).stdout
    x = array.array("f", raw)[0::2]
    window = [0.5 - 0.5 * math.cos(2 * math.pi * (i + 0.5) / SPAN) for i in range(SPAN)]
    tables = [[2 * window[i] * cmath.exp(-2j * math.pi * hz * i / RATE) / (SPAN / 2) for i in range(SPAN)] for hz in PILOTS]
    return [[abs(sum(a * b for a, b in zip(x[at:at + SPAN], t))) / PILOT for t in tables] for at in range(0, len(x) - SPAN, STEP)]


def run(name, attack):
    root = "%s/%s" % (WORK, name)
    os.makedirs(root + "/out")
    show = root + "/show.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(show + "/assets")
    starts = microphones(show + "/assets")
    with open(show + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    row = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    row["kind"] = "Color"
    for k in range(4):
        p["inputs"].append(dict(copy.deepcopy(row), id={"value": FIRST + k}, name="Mic %d" % (k + 1), kind={"Media": {"asset_uri": "asset://mic%d.wav" % (k + 1)}}))
        mine = copy.deepcopy(strip)
        mine["input"] = {"value": FIRST + k}
        mine["state"].update(follow_video=False, muted=False)
        mine["state"]["sends"]["master"] = True
        p["input_audio_strips"].append(mine)
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    p["stream_targets"] = [{"id": 1, "name": "Disk", "protocol": "Hls", "endpoint": "hls://%s/out/hls" % root, "output": {"value": 1}, "startup": "ReconcileDesiredState", "running": True}]
    group = {"number": 1, "name": "Panel", "members": [{"input": {"value": FIRST + k}} for k in range(4)]}
    if attack:
        group["attack_us"] = 5000
    p["mic_automix"] = {"groups": [group]}
    with open(show + "/project.json", "w") as f:
        json.dump(whole, f)
    ports = []
    for _ in range(2):
        s = socket.socket(); s.bind(("127.0.0.1", 0)); ports.append(s)
    http, control = [s.getsockname()[1] for s in ports]
    for s in ports:
        s.close()
    log = open(root + "/log", "w")
    d = subprocess.Popen([BIN + "/freemixd", "serve", show, "--port", str(http), "--control-listen", "127.0.0.1:%d" % control, "--native-media", "--allow-stream", "1",
                          "--record-program", root + "/out/take.mp4", "--record-wav", "--record-on-start"], stdin=subprocess.DEVNULL, stdout=log, stderr=log,
                         env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER))
    remote = lambda *a: cli("remote", "127.0.0.1:%d" % control, *a)
    ask = lambda method, project="": cli("agent", "call", method, "{}", "--control", "127.0.0.1:%d" % control, *(["--project", project] if project else []))
    seen, stats, last, states, project = 0, [], "", set(), ""
    try:
        began = time.monotonic()
        while time.monotonic() < began + LEAD + END + 6:
            time.sleep(1)
            check("%s: the daemon runs" % name, d.poll() is None, open(root + "/log").read()[-800:]) if d.poll() is not None else None
            if not project:
                r = ask("show.get")
                if r.returncode != 0:
                    last = r.stderr[-300:]
                    continue
                project = json.loads(r.stdout)["project"]
            r = ask("stats.get", project)
            if r.returncode == 0:
                rows = {x["metric"]: x.get("value") for x in json.loads(r.stdout)["rows"] if "subject" not in x}
                stats.append((rows.get("show.late"), rows.get("show.skipped"), rows.get("show.frame")))
            else:
                last = r.stderr[-300:]
            r = remote("mixer", "--json")
            if r.returncode == 0:
                rows = [s for s in json.loads(r.stdout)["shares"]["strips"] if s.get("now")]
                seen += len(rows) == 4
                if len(rows) == 4 and any(s["now"]["open"] for s in rows):
                    states.add(max(rows, key=lambda s: s["now"]["gain_millidb"])["member"]["input"])
            else:
                last = r.stderr[-300:]
    finally:
        if d.poll() is None:
            d.send_signal(signal.SIGTERM)
    code = d.wait(40)
    check("%s: the daemon ends cleanly" % name, code == 0, code if code == 0 else open(root + "/log").read()[-900:])
    check("%s: the mixer page's answer shows the gain of all four microphones, and who has the floor" % name, seen >= 20 and len(states) == 4, "%d answers, loudest in turn: %s %s" % (seen, sorted(states), last))
    check("%s: no frame of the show is late or skipped while it records and streams" % name, len(stats) >= 20 and stats[0][0] is not None and stats[-1][:2] == stats[0][:2],
          "%s to %s in %d answers" % (stats[:1], stats[-1:], len(stats)))
    check("%s: the stream was written" % name, len(glob.glob(root + "/out/hls/**/*.m3u8", recursive=True)) >= 1)
    wavs = glob.glob(root + "/out/*.wav")
    check("%s: one recording" % name, len(wavs) == 1, wavs)
    return starts, gains(wavs[0])


def judge(name, starts, g, strict):
    # The tones begin together 1 s into the files, each at an equal share.
    on = next((i for i, row in enumerate(g) if min(row) > 0.4), None)
    check("%s: all microphones start together, at equal shares" % name, on is not None and all(abs(db(v) + 6.02) < 0.5 for v in g[on + 20]), "" if on is None else ["%.2f" % db(v) for v in g[on + 20]])
    zero = on * STEP / RATE - 1.0
    at = lambda t: int(round((t + zero) * RATE / STEP))
    whole = range(at(1.2), at(LEAD + END - 0.5))
    power = [10 * math.log10(sum(v * v for v in g[i])) for i in whole]
    check("%s: the microphones add up to one open microphone at every moment" % name, -0.5 <= min(power) and max(power) <= 0.5, "%.3f to %.3f dB in %d pieces of 10 ms" % (min(power), max(power), len(power)))
    # Alone: nobody else has words from his start until 60 ms later.
    speaks = lambda k, t: any(who == k and a <= t - LEAD < a + LENGTH[k] for who, a in TURNS)
    alone = [(t, k) for t, k in starts if not any(speaks(o, t) or speaks(o, t + 0.06) for o in range(4) if o != k)]
    first = [(t, k, db(g[at(t + 0.02)][k])) for t, k in alone if any(who == k and abs(t - LEAD - a) < 0.5 for who, a in TURNS)]
    line = ", ".join("mic %d %.2f dB" % (k + 1, v) for _, k, v in first)
    if not strict:
        return min(v for _, _, v in first), line
    check("%s: 20 ms after a talker begins he is within 1 dB of full level" % name, len(first) >= 6 and min(v for _, _, v in first) >= -1.0, line)
    check("%s: also after his own pauses" % name, all(db(g[at(t + 0.02)][k]) >= -1.0 for t, k in alone), "%d starts" % len(alone))
    # Room noise only: after everybody's hold.
    for a, b in ((22.1, 24.6), (47.95, 50.4)):
        rows = g[at(LEAD + a):at(LEAD + b)]
        spread = max(20 * math.log10(max(r[k] for r in rows) / min(r[k] for r in rows)) for k in range(4) if min(r[k] for r in rows) > 0.05)
        shut = max(max(r[k] for r in rows) for k in range(4) if min(r[k] for r in rows) <= 0.05)
        check("%s: in %.1f s of room noise nothing moves" % (name, b - a), spread <= 0.3 and db(shut) < -20, "the open one by %.3f dB, the others below %.1f dB" % (spread, db(shut)))
    # A talker's own pauses, of the first turns, do not open the others.
    worst = max(g[i][o] for who, a in TURNS[:4] for i in range(at(LEAD + a + 0.4), at(LEAD + a + LENGTH[who] - 0.1)) for o in range(4) if o != who)
    check("%s: the closed microphones stay down through the talker's pauses" % name, db(worst) < -15, "at most %.1f dB" % db(worst))
    both = g[at(LEAD + 26.6):at(LEAD + 29.5)]
    mean = [db(math.sqrt(sum(r[k] ** 2 for r in both) / len(both))) for k in range(2)]
    check("%s: two who talk at once are both heard" % name, min(mean) > -9, "%.1f and %.1f dB on average" % tuple(mean))
    return min(v for _, _, v in first), line


for n in range(1, int(os.environ.get("FM_RUNS", "3")) + 1):
    print("--- run %d" % n)
    judge("run-%d" % n, *run("run-%d" % n, True), True)
low, line = judge("control", *run("control", False), False)
check("control: a group without an attack, as saved by earlier versions, misses the 1 dB, so the measurement can fail", low < -1.0, line)
print("PASS automix_daemon")
