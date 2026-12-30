"""The cases of ltc_daemon.sh: once at 25 frames a second, once at 29.97 with drop-frame and a file of 44100 Hz.

The timecode is hours away from the machine's clock, so nothing here can pass by the wrong clock. The recording has the
timecode as it came in on one track and the show's own timecode output on another; ltcdump reads both."""
import json, os, re, signal, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import Clip, read_pictures
from schedule_restart import check, note

TOOLS, WORK, BIN = os.environ["LTC_TOOLS"], os.environ["FM_WORK"], os.environ["FM_BIN"]
LTC, SIGNAL = 200, 40  # the input with the timecode, and how long it lasts


class Rate:
    def __init__(self, num, den, count, drop, hz, ltcgen):
        self.num, self.den, self.count, self.drop, self.hz, self.ltcgen = num, den, count, drop, hz, ltcgen
        self.fps = num / den

    def number(self, text):
        h, m, s, f = (int(x) for x in re.split("[:;.]", text))
        minutes = h * 60 + m
        return (minutes * 60 + s) * self.count + f - (2 * (minutes - minutes // 10) if self.drop else 0)


class Daemon(show.Daemon):
    def __init__(self, bundle, *more):
        self.number = len(show.DAEMONS) + 1
        self.http, self.control = show.ports(2)
        self.record = "%s/run%d.mkv" % (WORK, self.number)
        self.seen = []
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=show.OPERATOR, FREEMIX_VIEWER_TOKEN=show.VIEWER, FREEMIX_ADMIN_TOKEN=show.ADMIN)
        os.makedirs(env["HOME"], exist_ok=True)
        self.begun = time.time()
        with open("%s/daemon%d.log" % (WORK, self.number), "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                                       "--record-program", self.record, *more], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        show.DAEMONS.append(self)
        while self.state() is None:
            if self.p.poll() is not None or time.time() - self.begun > 60:
                with open("%s/daemon%d.log" % (WORK, self.number)) as f:
                    print(f.read()[-3000:], self.why)
                check("the daemon starts", False)
                show.finish()
            time.sleep(0.05)

    def timecode(self):
        r = self.cli("clock", "list", "--json", token=show.VIEWER)
        whole = json.loads(r.stdout) if r.returncode == 0 else {}
        return whole.get("timecode") or {}

    def until(self, state, seconds):
        end = time.time() + seconds
        while time.time() < end:
            got = self.timecode()
            # The offset is there one frame after the lock.
            if got.get("state") == state and (state != "Locked" or got.get("offset_ms") is not None):
                return got
            time.sleep(0.05)
        return self.timecode()

    def must(self, what, *words):
        r = self.cli(*words)
        check(what, r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")


def build(rate, start):
    """A show with two clips and one file whose right side is ltcgen's timecode from `start` on and whose left side is a tone."""
    bundle = "%s/show%d.freemix" % (WORK, rate.count)
    folder = bundle + "-clips"
    os.makedirs(folder)
    clips = [Clip(n, folder) for n in (3, 8)]
    ltc = folder + "/ltc.wav"
    subprocess.run([TOOLS + "/ltcgen", "-f", rate.ltcgen, "-s", str(rate.hz), "-t", start, "-l", "00:00:%d:00" % SIGNAL, ltc], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    movie = folder + "/ltc.mov"
    # After the signal the file goes on in silence: a cable that was pulled, not a file that ended.
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "color=gray:s=320x180:r=%d/%d" % (rate.num, rate.den), "-f", "lavfi", "-i", "sine=700:r=%d" % rate.hz, "-i", ltc,
                    "-filter_complex", "[2:a]apad[p];[1:a][p]join=inputs=2:channel_layout=stereo:map=0.0-FL|1.0-FR[a]", "-map", "0:v", "-map", "[a]", "-t", str(SIGNAL + 60),
                    "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", movie], check=True)
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets/clips", exist_ok=True)
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    fps = {"num": rate.num, "den": rate.den}
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims={"width": 320, "height": 180}, rate=fps)
    row = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    row["kind"] = "Color"
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for number, path in [(100 + c.number, c.path) for c in clips] + [(LTC, movie)]:
        name = "clips/" + os.path.basename(path)
        os.replace(path, bundle + "/assets/" + name)
        r, s = json.loads(json.dumps(row)), json.loads(json.dumps(strip))
        r.update(id={"value": number}, name="Input %d" % number, kind={"Media": {"asset_uri": "asset://" + name}})
        s["input"] = {"value": number}
        # The timecode is in nobody's mix.
        s["state"]["sends"]["master"] = False
        p["inputs"].append(r)
        p["input_audio_strips"].append(s)
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle, clips


def read_ltc(record, track, side, rate):
    """(frame number of the label, second in the recording) for each frame that ltcdump reads on that track."""
    path = "%s/track%d.wav" % (WORK, track)
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-i", record, "-map", "0:a:%d" % track, "-af", "pan=mono|c0=c%d" % side, "-c:a", "pcm_s16le", path], check=True)
    dump = subprocess.run([TOOLS + "/ltcdump", "-f", "%d/%d" % (rate.num, rate.den), path], capture_output=True, text=True).stdout.splitlines()
    rows = [re.match(r"[0-9a-fA-F]{8}\s+(\d\d:\d\d:\d\d[:;.]\d\d)\s*\|\s*(\d+)", x) for x in dump]
    # A file begins in the middle of the signal: ltcdump misses the first bits, so its first label can be a wrong one.
    return [(rate.number(r.group(1)), int(r.group(2)) / 48000) for r in rows if r][1:]


def label_time(rows, at, fps):
    """The timecode at a second of the recording, in frames, from the last label read before it."""
    before = [r for r in rows if r[1] <= at + 0.0005] or rows[:1]
    return before[-1][0] + (at - before[-1][1]) * fps


def case(rate, name):
    note("--- " + name)
    # The machine's clock is 3 hours and 17 minutes behind the timecode.
    base = int(time.time() + 3 * 3600 + 17 * 60) // 60 * 60
    if base % 86400 > 86000:
        base += 1200
    text = time.strftime("%H:%M:%S", time.gmtime(base))
    bundle, clips = build(rate, text + ":00")
    d = Daemon(bundle, "--record-track", "LTC in=strip:%d" % LTC, "--allow-record-strip", str(LTC), "--record-track", "LTC out=aux:A", "--record-track-codec", "pcm")
    r = d.cli("clock", "timecode", "input=%d" % LTC, "channel=1", "zone=UTC", "hold=1000", "out=a:left:-12")
    check("the source is selected", r.returncode == 0, r.stderr.strip()[:300])
    wrong = d.until("NoChannel", 1.0).get("state")
    note("on the side with the tone it says: %s" % wrong)
    check("a tone is no timecode", d.timecode().get("state") in ("Waiting", "NoChannel"), d.timecode())
    d.must("the other side of the input", "clock", "timecode", "input=%d" % LTC, "channel=2", "zone=UTC", "hold=1000", "out=a:left:-12")
    got = d.until("Locked", 5)
    check("the timecode is read", got.get("state") == "Locked" and not got.get("alarm") and got.get("rate") == rate.count, got)
    away = (got.get("offset_ms") or 0) / 1000
    check("the status says how far it is from the machine's clock", 3 * 3600 < away < 3.5 * 3600, "%.3f s" % away)
    r = d.cli("clock", "list", token=show.VIEWER)
    note("the console says: " + next((x for x in r.stdout.splitlines() if "timecode" in x), r.stdout[:200]))
    word = lambda n, c: "%d:%d:60:cut:media" % (n, 100 + c.number)
    d.must("a list of two clips", "playlist", "set", "off", word(1, clips[0]), word(2, clips[1]))
    now = d.timecode()
    at = rate.number(now["text"]) / rate.count if not rate.drop else rate.number(now["text"]) / rate.fps
    first = int(at) + 8
    lost = SIGNAL + base % 86400 + 9  # nine seconds after the signal ends
    starts = [show.start_word(1, base - base % 86400 + first, "UTC", "entry=1"), show.start_word(2, base - base % 86400 + lost, "UTC", "entry=2")]
    d.must("two starts by the time of day of the timecode", "playlist", "times", "set", *starts)
    d.must("recording begins", "record", "start", "1")
    gone = d.until("Holding", SIGNAL + 10)
    check("the end of the signal is bridged first, with an alarm", gone.get("state") == "Holding" and gone.get("alarm"), gone)
    gone = d.until("Lost", 3)
    check("then it is lost", gone.get("state") == "Lost" and gone.get("alarm"), gone)
    time.sleep(9 + 5)
    r = d.cli("record", "stop", "1")
    time.sleep(3)
    d.p.send_signal(signal.SIGTERM)
    d.p.wait(30)

    came, sent = read_ltc(whole_film(d.record), 1, 1, rate), read_ltc(d.record, 2, 0, rate)
    check("both timecodes are in the recording", len(came) > 15 * rate.count and len(sent) > 30 * rate.count, "%d frames came in, %d went out" % (len(came), len(sent)))
    if not came or not sent:
        return
    probe = json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "format_tags:stream_tags", "-of", "json", d.record], capture_output=True, text=True).stdout)
    tags = [probe.get("format", {}).get("tags", {})] + [s.get("tags", {}) for s in probe["streams"]]
    stamp = next((v for t in tags for k, v in t.items() if k.lower() == "timecode"), None)
    heard = label_time(came, 0.0, rate.fps)
    check("the recording's own timecode is the one that came in, within a frame", stamp is not None and abs(rate.number(stamp) - heard) <= 1, "%s on the file, %.2f frames off" % (stamp, rate.number(stamp) - heard if stamp else 0))
    pictures = read_pictures(d.record)
    # A label names a frame of the timecode's own rate: its time of day is that of its number at that rate.
    for n, (second, clip) in enumerate([(first, clips[0]), (lost, clips[1])]):
        seen = [i for i, p in enumerate(pictures) if p is not None and p[0] == clip.number]
        if n == 1:
            # The clip was on air before, after the first one: this is where it begins again.
            seen = [i for i in seen if i / rate.fps > (lost - first) - 3 and pictures[i][1] <= 1]
        begin = seen[0] / rate.fps if seen else -1
        due = rate.number(time.strftime("%H:%M:%S:", time.gmtime(second)) + ("02" if rate.drop and second % 60 == 0 and second // 60 % 10 else "00"))
        off = label_time(came, begin, rate.fps) - due if seen else 999
        what = "the timed start is on the frame that the timecode names" if n == 0 else "a start nine seconds after the loss comes when it would have come"
        check(what + ", within a frame", seen and abs(off) <= 1.05 and pictures[seen[0]][1] <= 1, "%.2f frames off, first picture %s" % (off, pictures[seen[0]] if seen else None))
    jumps = [(a, b) for a, b in zip(sent, sent[1:]) if b[0] - a[0] != 1]
    lines = [(a, b) for a, b in zip(came, came[1:]) if b[0] - a[0] != 1]
    check("the output counts on through the loss without a jump", not jumps, "%s; in what came in: %s; begins %s and %s" % (jumps[:3], lines[:3], sent[:3], came[:3]))
    apart = [label_time(sent, t, rate.fps) - n for n, t in came if sent[0][1] <= t]
    check("the output says the same as what comes in, within a frame", apart and max(map(abs, apart)) <= 1, "%.2f to %.2f frames" % (min(apart), max(apart)))


CASES = [(Rate(25, 1, 25, False, 48000, "25/1"), "25 frames a second"),
         (Rate(30000, 1001, 30, True, 44100, "30000/1001df"), "29.97 frames a second, drop-frame, 44100 Hz")]
if __name__ == "__main__":
    try:
        for rate, name in CASES:
            case(rate, name)
    finally:
        for d in show.DAEMONS:
            if d.p.poll() is None:
                d.p.kill()
    print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS ltc_daemon")
    sys.exit(bool(show.FAILED))
