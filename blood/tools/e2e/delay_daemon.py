"""The cases of delay_daemon.sh. Every picture of the movie and of the stream says which one it is, and a beep starts at 0.25 s of
each second of both (schedule_media.py), so a recording of Program tells how late a picture is and whether its sound came along."""
import json, os, re, struct, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from inputs_daemon_kit import runs, smooth
from schedule_media import H, W, picture, read_beeps, read_pictures
from schedule_restart import check, note, ports

WORK, BIN, FPS = os.environ["FM_WORK"], os.environ["FM_BIN"], 30
MOVIE, OTHER, FRAMES = 50, 51, 3900
WINDOW, HOLD = 1000, 300


def coded(clip, frames, *out):
    """Pictures 0..frames of a clip with their beeps, through FFmpeg."""
    pcm = WORK + "/sound%d.pcm" % clip
    second = b"".join(struct.pack("<hh", *[(16000 if int(i / 48000 * 2000) % 2 else -16000) if 12000 <= i < 13920 else 0] * 2) for i in range(48000))
    with open(pcm, "wb") as f:
        f.write(second * (frames // FPS))
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-", "-f", "s16le", "-ar", "48000", "-ac", "2", "-i", pcm,
                          "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "15", "-bf", "0", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "128k", *out], stdin=subprocess.PIPE)
    for n in range(frames):
        p.stdin.write(picture(clip, n))
    p.stdin.close()
    if p.wait():
        raise RuntimeError("ffmpeg could not make clip %d" % clip)


def build(name, kind, asset=None):
    bundle = WORK + "/" + name + ".freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    if asset:
        os.link(asset, bundle + "/assets/movie.mp4")
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    for number, title, what in ((MOVIE, "Delayed", kind), (OTHER, "Not granted", "Color")):
        row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
        row.update(id={"value": number}, name=title, kind=what)
        strip["input"] = {"value": number}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    p["automix"].update(enabled=True, master_afv=True)
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    return bundle


class Daemon(show.Daemon):
    def __init__(self, bundle, *more):
        show.BUNDLE = bundle
        super().__init__(*more)

    def must(self, *words):
        r = self.cli(*words)
        check(" ".join(words)[:110], r.returncode == 0, (r.stderr or r.stdout).strip()[:300] if r.returncode else "")
        return r.stdout

    def refused(self, words, *hints):
        r = self.cli(*words)
        said = (r.stderr or r.stdout).strip()
        check("refused: " + " ".join(words), r.returncode != 0 and all(h in said for h in hints), said[:300])

    def lane(self):
        return json.loads(self.cli("live-delay", "status", "--json").stdout)["lanes"][0]

    def until(self, what, good, limit=60):
        end = time.time() + limit
        while time.time() < end:
            lane = self.lane()
            if good(lane):
                return lane
            time.sleep(0.2)
        check(what, False, lane)
        return lane

    def rss(self):
        with open("/proc/%d/status" % self.p.pid) as f:
            return int(re.search(r"VmRSS:\s+(\d+)", f.read()).group(1)) * 1024

    def end(self):
        self.p.terminate()
        check("the daemon ends", self.p.wait(40) == 0, self.p.returncode)


def steady(pictures, clip, least=20):
    """(index, how many, index minus picture number) of each stretch in which the source runs one picture for each recorded one."""
    out = []
    for i, p in enumerate(pictures):
        if not p or p[0] != clip:
            continue
        late = i - p[1]
        if out and out[-1][2] == late and out[-1][0] + out[-1][1] == i:
            out[-1][1] += 1
        else:
            out.append([i, 1, late])
    return [tuple(s) for s in out if s[1] >= least]


def judge_sound(name, path, pictures, stretches, clip):
    """Each beep belongs to a quarter past its second: how many frames it lies from the picture that shows that moment."""
    beeps, _ = read_beeps(path)
    apart = []
    for at in beeps:
        i = int(at * FPS)
        for first, count, late in stretches:
            # Away from the ends of the stretch, where the mixer still blends.
            if first + 6 <= i < first + count - 6:
                source = at * FPS - late  # the source's moment on the picture's own line
                apart.append(((source / FPS - 0.25 + 0.5) % 1 - 0.5) * FPS)
    check("%s: the sound stays within one frame of its picture" % name, len(apart) >= 8 and all(abs(a) <= 1 for a in apart),
          "%d beeps, %.2f to %.2f frames" % (len(apart), min(apart or [99]), max(apart or [99])))


def exact():
    movie = WORK + "/movie.mp4"
    coded(9, FRAMES, movie)
    bundle = build("delay", {"Media": {"asset_uri": "asset://movie.mp4"}}, movie)
    said = subprocess.run([BIN + "/freemix-cli", "live-delay-estimate", bundle, "%d+%d" % (WINDOW, HOLD)], capture_output=True, text=True, check=True).stdout
    note("estimate: " + said.replace("\n", " "))
    mib = int(re.search(r"^mib=(\d+)", said, re.M).group(1))
    # One MiB less than the estimate must not start, and must say what is missing.
    short = subprocess.run([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(ports(1)[0]), "--live-delay", "%d=%d+%d" % (MOVIE, WINDOW, HOLD), "--live-delay-mib", str(mib - 1)],
                           capture_output=True, text=True, timeout=60, env=dict(os.environ, HOME=WORK, FREEMIX_OPERATOR_TOKEN=show.OPERATOR))
    check("one MiB less than the estimate does not start", short.returncode != 0 and "needs %d MiB" % mib in short.stderr + short.stdout, (short.stderr + short.stdout).strip()[-200:])
    clips = WORK + "/clip.mp4"
    d = Daemon(bundle, "--live-delay", "%d=%d+%d" % (MOVIE, WINDOW, HOLD), "--live-delay-mib", str(mib), "--live-delay-clips", clips)
    d.must("playlist", "set", "off", "1:%d:9000:cut" % MOVIE)
    d.must("playlist", "start")
    time.sleep(4)
    before, first = d.rss(), d.lane()
    check("the daemon reserves what was estimated", (first["reserved_bytes"] + 2 ** 20 - 1) // 2 ** 20 == mib, first["reserved_bytes"])
    d.must("input", "delay", str(MOVIE), "30")
    time.sleep(4)
    d.must("input", "delay", str(MOVIE), "150")
    time.sleep(4)
    d.refused(["input", "delay", str(MOVIE), str(WINDOW)], "at most %d frames" % (WINDOW - 1))
    d.refused(["input", "delay", str(OTHER), "583"], "at most 582 frames", "--live-delay %d=FRAMES" % OTHER)
    d.refused(["input", "delay", str(MOVIE), "3601"], "0..3600")
    check("the listing says how late it is", " delay=150" in d.cli("input", "list").stdout)
    d.until("30 s of history", lambda l: l["edge"] > 960)
    d.must("input", "delay", str(MOVIE), "900")
    time.sleep(5)
    lane = d.lane()
    check("the status says 30 s", lane["behind"] == 900 and lane["behind_ms"] == 30000 and lane["state"] == "Live", (lane["behind"], lane["behind_ms"], lane["state"]))
    undo = json.loads(d.cli("input", "list", "--json").stdout)
    check("the saved delay is in the list for programs", any(r["input"] == MOVIE and r["frames"] == 900 for r in undo["video_delays"]))
    d.must("input", "delay", str(MOVIE), "0")
    time.sleep(3)
    d.must("live-delay", str(MOVIE), "freeze")
    time.sleep(2)
    d.must("live-delay", str(MOVIE), "play")
    time.sleep(2)
    d.must("live-delay", str(MOVIE), "loop", "100", "45")
    time.sleep(5)
    d.must("live-delay", str(MOVIE), "live")
    time.sleep(2)
    d.must("live-delay", str(MOVIE), "save", "149", "150")
    lane = d.until("the clip is saved", lambda l: l["clip"] != "Saving")
    check("the clip is saved", lane["clip"] == "Saved" and lane["clip_taken"] == lane["clip_frames"] == 150, (lane["clip"], lane["clip_taken"]))
    # Fill the whole window, then compare.
    lane = d.until("the history is full", lambda l: l["edge"] - l["oldest"] == WINDOW)
    time.sleep(1)
    after = d.rss()
    check("the history stays within its estimate", lane["used_bytes"] <= lane["reserved_bytes"] and after - before <= lane["reserved_bytes"],
          "%d MiB used of %d; the process grew by %d MiB from its fourth second" % (lane["used_bytes"] >> 20, lane["reserved_bytes"] >> 20, (after - before) >> 20))
    check("nothing was missed", lane["underruns"] == lane["refused"] == lane["skipped"] == 0, {k: lane[k] for k in ("underruns", "refused", "skipped", "repeats", "silent")})
    d.end()

    got = read_pictures(d.record)
    rows = steady(got, 9)
    note("%d pictures; steady stretches (index, count, late): %s" % (len(got), rows))
    start = rows[0][2]
    late = [r[2] - start for r in rows]
    for frames in (30, 150, 900):
        check("a delay of %d frames is exactly that" % frames, frames in late, late)
    # Freeze: one picture stands, play goes on with the next one. Loop: 45 pictures again and again.
    whole = [p[1] if p else None for p in got]
    held = [(sum(n for _, n in runs(got)[:k]), p, n) for k, (p, n) in enumerate(runs(got)) if p and n > 40]
    check("the freeze holds one picture for the time it was asked for", len(held) == 1 and 55 <= held[0][2] <= 80, held)
    if len(held) == 1:
        at, p, n = held[0]
        check("play goes on with the very next picture", whole[at + n:at + n + 20] == list(range(p[1] + 1, p[1] + 21)), whole[at + n:at + n + 5])
    turns = [i for i in range(1, len(whole)) if whole[i] is not None and whole[i - 1] is not None and whole[i] == whole[i - 1] - 44]
    check("the loop repeats 45 pictures without a gap", len(turns) >= 2 and all(b - a == 45 for a, b in zip(turns, turns[1:])) and all(smooth(got[a:b]) for a, b in zip(turns, turns[1:])), turns)
    shown = next(i for i, p in enumerate(got) if p)
    check("no broken or black picture on Program", None not in got[shown:], [i for i, p in enumerate(got) if p is None and i > shown][:9])
    judge_sound("movie", d.record, got, rows, 9)

    clip = read_pictures(clips)
    numbers = [p[1] if p else None for p in clip]
    check("the clip holds the 150 pictures asked for, each once", len(clip) == 150 and None not in numbers and numbers == list(range(numbers[0], numbers[0] + 150)), (len(clip), numbers[:2], numbers[-2:]))
    long = {s["codec_type"]: float(s["duration"]) for s in json.loads(subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,duration", "-of", "json", clips], capture_output=True, text=True).stdout)["streams"]}
    check("the clip is 5 s long, picture and sound", abs(long.get("video", 0) - 5) < 0.001 and abs(long.get("audio", 0) - 5) < 0.05, long)
    beeps, _ = read_beeps(clips)
    apart = [((at + numbers[0] / FPS - 0.25 + 0.5) % 1 - 0.5) * FPS for at in beeps]
    check("the clip's sound is within one frame of its picture", len(apart) >= 4 and all(abs(a) <= 1 for a in apart), [round(a, 2) for a in apart])


def network():
    """A stream that keeps its own time: its pictures arrive when they arrive."""
    port = ports(1)[0]
    stream = WORK + "/stream.ts"
    coded(12, 1800, "-f", "mpegts", stream)
    sender = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-re", "-i", stream, "-c", "copy", "-f", "mpegts", "-listen", "1", "http://127.0.0.1:%d/live.ts" % port])
    try:
        d = Daemon(build("stream", {"NetworkStream": {"config": {"url": "http://127.0.0.1:%d/live.ts" % port}}}), "--allow-network-input", str(MOVIE), "--live-delay", "%d=200" % MOVIE)
        d.must("playlist", "set", "off", "1:%d:9000:cut" % MOVIE)
        d.must("playlist", "start")
        d.until("the stream arrives", lambda l: l["edge"] > 240)
        d.must("input", "delay", str(MOVIE), "150")
        time.sleep(8)
        d.must("input", "delay", str(MOVIE), "0")
        time.sleep(3)
        lane = d.lane()
        d.end()
        got = read_pictures(d.record)
        rows = steady(got, 12, 60)
        note("stream: %d pictures, stretches %s; repeats=%d silent=%d" % (len(got), rows, lane["repeats"], lane["silent"]))
        longest = [max((r for r in rows if lo <= r[2] - rows[0][2] <= hi), key=lambda r: r[1], default=None) for lo, hi in ((-10, 10), (140, 160))]
        check("the stream is 150 frames late, within one", None not in longest and abs(longest[1][2] - longest[0][2] - 150) <= 1, longest)
        judge_sound("stream", d.record, got, rows, 12)
    finally:
        sender.kill()
        sender.wait()


try:
    exact()
    network()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS delay_daemon")
sys.exit(bool(show.FAILED))
