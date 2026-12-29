"""The cases of recorder_late.sh. Program is a movie whose every picture says its number, with a beep at 0.25 s of each second, so
each file tells which part of the show it holds and whether its sound belongs to its pictures."""
import glob, json, os, re, signal, subprocess, sys, threading, time, urllib.request
from program_film import whole_film

# The daemon's times that the limits below stand on:
#   8.5 s   a stopped encoder is refused more: SINK_BACKLOG_S of 8 s and a queue of half a second at 640x360. Limit here 20 s.
#   16 s    after that its file is given up: drain_ms of 15 s and 1 s until SIGKILL (END_ENCODER). Limit here 25 s.
#   1 s     the wait after a crash, twice as long after each one that follows soon: 2, 4, 8 s (late_wait_ms). 8 s are given for the first.
#   18 s    the daemon's end waits no longer for its files (service_outputs). Limit here 60 s.
# A recording pauses while LATE_FILES = 2 files are late and a third is refused. Stopped encoders do not reach that: the first file is
# gone at 16 s, the third is refused at 17 s. Only the unit tests cover the pause.
CAMERA = 3  # the third row of `last` and `stem` in the case of a camera

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from delay_kit import coded, movie_bundle
from schedule_media import read_beeps, read_pictures
from own_mount import runs_as
from schedule_restart import FPS, OPERATOR, WORK, check, note

MOVIE, FRAMES = 50, 3900


class Daemon(show.Daemon):
    def recorders(self):
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        with urllib.request.urlopen(q, timeout=10) as r:
            return [d for d in json.load(r)["destinations"] if d["kind"] == "recorder"]

    def told(self, slot):
        """What a session is told of this recorder: its sample of the recorder status, and the CLI's line for people."""
        r = self.cli("record", "status", "--json")
        row = next((x for x in json.loads(r.stdout)["recorders"] if x["recorder"] == slot), {}) if r.returncode == 0 else {}
        line = next((x for x in self.cli("record", "status").stdout.splitlines() if x.startswith("recorder id=%d " % slot)), "")
        return row.get("runtime") or {}, line

    def desk(self):
        """The cameras' recordings: the lanes, and the ticks that the show skipped, which no lane counts as missing."""
        q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % self.http, headers={"Authorization": "Bearer " + OPERATOR})
        with urllib.request.urlopen(q, timeout=10) as r:
            return json.load(r)["iso"]

    def camera(self):
        return self.desk()["lanes"][0]

    def encoders(self, word=b"libx264"):
        """The recorders' FFmpeg processes, oldest first."""
        out = []
        for pid in subprocess.run(["pgrep", "-P", str(self.p.pid)], capture_output=True, text=True).stdout.split():
            try:
                with open("/proc/%s/cmdline" % pid, "rb") as f:
                    if word in f.read():
                        out.append(int(pid))
            except OSError:
                pass
        return sorted(out)

    def until(self, what, good, limit):
        end = time.time() + limit
        while time.time() < end:
            if good():
                return True
            time.sleep(0.1)
        return check(what, False, self.recorders())

    def end(self):
        begun = time.time()
        self.p.terminate()
        try:
            code = self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            code = "killed"
        with open(self.log) as f:
            return code, time.time() - begun, f.read()


def lengths(path):
    """(pictures, seconds of picture, seconds of sound, where each begins), or None for a file that does not play without a complaint."""
    r = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-show_entries", "stream=codec_type,nb_read_packets,duration,start_time", "-of", "json", path], capture_output=True, text=True)
    if r.returncode or r.stderr.strip():
        note("%s: ffprobe ends with %s: %s" % (os.path.basename(path), r.returncode, r.stderr.strip()[:400]))
        return None
    s = {x["codec_type"]: x for x in json.loads(r.stdout)["streams"]}
    if not {"video", "audio"} <= set(s):
        note("%s has %s" % (os.path.basename(path), sorted(s)))
        return None
    return int(s["video"]["nb_read_packets"]), float(s["video"]["duration"]), float(s["audio"]["duration"]), float(s["video"]["start_time"]), float(s["audio"]["start_time"])


def beats(path, pictures):
    """(second of the movie, frames that its beep lies from the picture it belongs to), where the pictures around it run on."""
    out = []
    for at in read_beeps(path)[0]:
        i = int(at * FPS)
        near = pictures[max(0, i - 2):i + 3]
        if len(near) < 5 or None in near or [p[1] - near[0][1] for p in near] != [0, 1, 2, 3, 4]:
            continue
        shown = pictures[i][1] + at * FPS - i
        off = (shown / FPS - 0.25 + 0.5) % 1 * FPS - 0.5 * FPS
        out.append((round((shown - off) / FPS - 0.25), off))
    return out


def together(path, pictures):
    return [off for _, off in beats(path, pictures)]


def beside(some, others):
    """How many frames each beep lies further from its picture than the same beep in another recording."""
    others = dict(others)
    return [off - others[second] for second, off in some if second in others]


def judge_can_fail():
    """The same movie with its sound 100 ms late has to be three frames apart."""
    late = WORK + "/shifted.mp4"
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-i", WORK + "/movie.mp4", "-c:v", "copy", "-af", "adelay=100:all=1", "-t", "8", late], check=True)
    beeps = beats(late, read_pictures(late))
    for name, apart in (("three frames", [off for _, off in beeps]), ("three frames beside the movie itself", beside(beeps, beats(WORK + "/movie.mp4", read_pictures(WORK + "/movie.mp4"))))):
        check("sound that is 100 ms late is seen as " + name, len(apart) > 3 and all(2.8 < a < 3.2 for a in apart), [round(a, 2) for a in apart])


def hole(whole, before, after):
    """(fewest, most) ticks between two files, read from a recording of the same show that has no hole: what it holds between the last
    movie picture of the one file and the first of the next.
    That recording has a picture for every tick, also for those that a busy show skipped, so `most` is exact for Program's recorders,
    which count skipped ticks in a hole as missing. Nothing is allowed for them there: any picture that is in no file and not told
    counts here. A camera's lane has no tick for a skipped one; the daemon tells them apart, as `skipped`. Its hole has `most` less the
    skipped ticks in it, and never less than `fewest`, which counts each picture once."""
    end, begin = next(p for p in reversed(before) if p)[1], next(p for p in after if p)[1]
    inside = [p[1] for p in whole if p and end < p[1] < begin]
    copies = lambda frame, file: sum(1 for p in file if p and p[1] == frame)
    # A picture that was repeated at an edge of the hole is partly in the file beside it.
    return len(set(inside)), len(inside) + copies(end, whole) - copies(end, before) + copies(begin, whole) - copies(begin, after)


def judge(name, d, slot, log, quiet=True, whole=None):
    """-> (files, ticks in no file between the first and the last)"""
    row = d.last[slot - 1]
    files = sorted(glob.glob(d.stem[slot - 1] + "*.mp4"), key=lambda p: (len(p), p))
    parts, pictures = [], []
    held_by_all = read_pictures(whole_film(whole)) if whole else None
    if slot == CAMERA:
        # A live input on a busy machine can itself be some frames off for a while, and Program then shows that too. srt_sync.sh judges
        # the input. This one judges the recorder, so by what Program's recording of the same show has.
        shown = beats(whole, held_by_all)
        note("%s: in Program its sound lies %s frames from the picture" % (name, "%.2f to %.2f" % (min(shown, key=lambda b: b[1])[1], max(shown, key=lambda b: b[1])[1]) if shown else "-"))
    for path in files:
        size, own = lengths(path), os.path.basename(path)
        if not check("%s: %s plays" % (name, own), size is not None):
            continue
        # read_beeps counts from the first sample, so a track that begins later would not show there.
        check("%s: %s: sound and picture begin together" % (name, own), abs(size[3] - size[4]) < 0.002, size[3:])
        got = read_pictures(path)
        first = next((i for i, p in enumerate(got) if p), None)
        check("%s: %s: sound and picture are equally long" % (name, own), abs(size[1] - size[0] / FPS) < 0.002 and abs(size[2] - size[1]) < 0.05, size)
        if first is None:
            note("%s: no movie in it" % own)
            continue
        start = got[first][1] - first
        beeps = beats(path, got)
        apart = beside(beeps, shown) if slot == CAMERA else [off for _, off in beeps]
        parts.append((start, len(got)))
        pictures.append(got)
        held = sum(a == b for a, b in zip(got[first:], got[first + 1:]))
        note("%s: show frames %d to %d, %d pictures held, %d beeps judged, %s frames apart" % (own, start, start + len(got), held, len(apart), "%.2f to %.2f" % (min(apart), max(apart)) if apart else "-"))
        if apart and slot == CAMERA:
            check("%s: %s: sound as far from its picture as in Program" % (name, own), all(abs(a) <= 0.5 for a in apart), [round(a, 2) for a in apart][:20])
        elif apart:
            check("%s: %s: sound within one frame of its picture" % (name, own), all(abs(a) <= 1.2 for a in apart), [round(a, 2) for a in apart][:20])
        elif quiet:
            check("%s: %s has a beep to judge" % (name, own), len(got) < 2 * FPS, len(got))
        if not quiet and path == files[-1]:
            check("%s: %s: enough beeps after the load to judge" % (name, own), len(apart) >= 5, len(apart))
    holes = [hole(held_by_all, a, b) for a, b in zip(pictures, pictures[1:])] if whole else []
    who = "ISO_CUT\tv=1\tinput=%d" % MOVIE if slot == CAMERA else "RECORDER_CUT\tv=1\tslot=%d" % slot
    told = [int(n) for n in re.findall("FREEMIXD_" + who + r"\t.*?missing_frames=(\d+)", log)]
    note("%s: holes between the files %s, the daemon tells %s, missing %s, repeated %s" % (name, holes, told, row.get("missing", 0), row["repeated"]))
    return parts, holes, told


def on_air(d):
    for words in (["playlist", "set", "off", "1:%d:9000:cut" % MOVIE], ["playlist", "start"]):
        r = d.cli(*words)
        check(" ".join(words), r.returncode == 0, r.stderr.strip()[:200])


def start(size, *more):
    movie = WORK + "/movie.mp4"
    if not os.path.exists(movie):
        coded(MOVIE, FRAMES, movie)
    show.BUNDLE = movie_bundle("late%d" % len(show.DAEMONS), {"Media": {"asset_uri": "asset://movie.mp4"}}, movie, MOVIE, size)
    second = "%s/second%d.mp4" % (WORK, len(show.DAEMONS) + 1)
    d = Daemon("--record-program-2", second, *more)
    d.stem = [d.record[:-4], second[:-4]]
    on_air(d)
    return d


def alone(case):
    """Runs a case and leaves no daemon or encoder of it to the next one, whichever way it ends."""
    try:
        case()
    finally:
        for d in show.DAEMONS:
            if d.p.poll() is None:
                left = d.encoders()
                d.p.kill()
                d.p.wait()
                for pid in left:
                    try:
                        os.kill(pid, signal.SIGKILL)
                    except OSError:
                        pass


def running(d):
    return [r["state"] for r in d.recorders()] == ["recording"] * 2


def stopped():
    d = start((640, 360))
    d.until("both recorders run", lambda: running(d) and len(d.encoders()) == 2, 20)
    check("a recording begun with the daemon is its first take", all((r.get("recording") or {}).get("number") == 1 for r in d.recorders()), [r.get("recording") for r in d.recorders()])
    time.sleep(5)
    # Which encoder is whose: the one that is stopped decides.
    old = d.encoders()[0]
    os.kill(old, signal.SIGSTOP)
    begun = time.time()
    if not d.until("a new encoder replaces the one that is late", lambda: len(d.encoders()) == 3, 20):
        return
    note("a new file after %.1f s" % (time.time() - begun))
    d.until("the late encoder is given up", lambda: old not in d.encoders(), 25)
    note("the late file ends after %.1f s" % (time.time() - begun))
    time.sleep(5)
    check("both recorders record", running(d), [(r["state"], r.get("fault")) for r in d.recorders()])
    if len(d.encoders()) == 2:
        os.kill(d.encoders()[-1], signal.SIGKILL)
        time.sleep(8)
        check("both recorders record after an encoder was killed", running(d), [(r["state"], r.get("fault")) for r in d.recorders()])
    d.last = d.recorders()
    slot = next((r["id"] for r in d.last if r.get("cut")), 1)
    row, (sample, line), (whole, calm) = d.last[slot - 1], d.told(slot), d.told(3 - slot)
    gaps = sample.get("gaps") or {}
    check("a session is told what the files lack, and why", gaps.get("missing", 0) == row["missing"] > 0 and (gaps.get("cut_by") or {}).get("code") == "FfmpegExited", (sample, row))
    check("the command line says the same", " unconfirmed=%d " % (row["missing"] - row["dropped"]) in line + " " and " cut_by=ffmpeg_exited" in line and " missing=%d " % row["missing"] in line + " ", line)
    check("nothing is missing from the other recorder", (whole.get("gaps") or {}).get("missing", 0) == 0 and " skipped=" not in calm and " unconfirmed=" not in calm, (whole, calm))
    code, seconds, log = d.end()
    check("the daemon ends in order", code == 0, "%s after %.1f s" % (code, seconds))
    parts, holes, told = judge("the late recorder", d, slot, log, whole=d.stem[2 - slot] + ".mp4")
    check("its take goes on in a second and a third file", len(parts) == 3, parts)
    check("each cut is told once", len(told) == 2, told)
    missing = d.last[slot - 1].get("missing", 0)
    check("the holes are what is told", len(holes) == 2 and abs(sum(most for _, most in holes) - missing) <= 3 and all(most >= t - 3 for (_, most), t in zip(holes, told)), (holes, told, missing))
    check("the reasons are true", re.findall(r"FREEMIXD_RECORDER_CUT.*reason=([a-z_]+)", log) == ["fell_behind", "ffmpeg_exited"], re.findall(r"FREEMIXD_RECORDER_CUT.*", log))
    judge_other = judge("the other recorder", d, 3 - slot, log)
    check("the other recorder made one whole file", len(judge_other[0]) == 1 and not judge_other[2], judge_other[0])


def waiting():
    """The daemon ends while a recording waits for its next file: the closing log counts that wait too, not one tick of it."""
    d = start((640, 360))
    if not d.until("both recorders run", lambda: running(d) and len(d.encoders()) == 2, 20):
        return
    time.sleep(3)
    other = d.encoders()[1]
    mine = lambda: [pid for pid in d.encoders() if pid != other]

    def cuts():
        with open(d.log) as f:
            return re.findall(r"FREEMIXD_RECORDER_CUT\tv=1\tslot=(\d+)", f.read())

    # The waits after four crashes soon after each other are 1, 2, 4 and 8 s. The last one is long enough to end the daemon in.
    for n in range(1, 5):
        if not d.until("encoder %d of the recording runs" % n, lambda: len(mine()) == 1, 15):
            return
        time.sleep(1)
        os.kill(mine()[0], signal.SIGKILL)
        if not d.until("crash %d is told" % n, lambda: len(cuts()) == n, 5):
            return
    begun, slot = time.time(), int(cuts()[-1])
    time.sleep(3)
    row = d.recorders()[slot - 1]
    wait = time.time() - begun
    code, seconds, log = d.end()
    check("the daemon ends while the recording waits", row["state"] == "failed" and set(cuts()) == {str(slot)} and len(cuts()) == 4 and wait < 6, (row["state"], cuts(), round(wait, 2)))
    check("it ends by itself", code != "killed", "%s after %.1f s" % (code, seconds))
    line = re.findall(r"recorder %d: could not keep up: .*, (\d+) ticks lost" % slot, log)
    known = row.get("dropped", 0) + row.get("cut", 0)
    more = int(line[0]) - known if len(line) == 1 else -1
    note("the last wait ran for %.2f s; %d ticks were counted before the end, the closing log tells %s" % (wait, known, line))
    # The show goes on until the daemon has ended, and those ticks are in no file either: at most `seconds` more, one second for the edges.
    check("the closing log counts the wait up to the end", (wait - 1) * FPS <= more <= (wait + seconds + 1) * FPS, (more, wait * FPS, seconds * FPS))


def camera():
    """The same for the recording of one camera beside Program: its encoder is stopped, then the next one killed."""
    port, = show.ports(1)
    movie = WORK + "/movie.mp4"
    if not os.path.exists(movie):
        coded(MOVIE, FRAMES, movie)
    link = {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % port, "mode": "Listener", "reconnect_attempts": 200, "reconnect_delay_ms": 200, "jitter_ms": 120}}}
    show.BUNDLE = movie_bundle("camera", link, None, MOVIE, (640, 360))
    path = WORK + "/cam.mp4"
    # The rate is only there to tell its encoder from Program's.
    d = Daemon("--srt-input", "%d=listener:127.0.0.1:%d" % (MOVIE, port), "--record-iso", "%d=%s" % (MOVIE, path), "--record-iso-bitrate-kbps", "4321")
    d.stem = [d.record[:-4], None, path[:-4]]
    sender = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-re", "-i", movie, "-c", "copy", "-f", "mpegts", "srt://127.0.0.1:%d?mode=caller&transtype=live&latency=120000" % port])
    try:
        mine = lambda: d.encoders(b"4321k")
        if not d.until("the camera is recorded", lambda: d.camera()["state"] == "recording" and len(mine()) == 1, 30):
            return
        # Program shows the camera too, so its recording has every tick of the show to measure the holes with.
        on_air(d)
        time.sleep(8)
        old, others = mine()[0], set(d.encoders()) - set(mine())
        os.kill(old, signal.SIGSTOP)
        begun = time.time()
        if not d.until("a new encoder replaces the camera's late one", lambda: len(mine()) == 2, 20):
            return
        note("a new file after %.1f s" % (time.time() - begun))
        d.until("the camera's late encoder is given up", lambda: old not in mine(), 25)
        time.sleep(5)
        check("the camera is recorded again", d.camera()["state"] == "recording", d.camera())
        os.kill(mine()[-1], signal.SIGKILL)
        time.sleep(8)
        check("the camera is recorded after its encoder was killed", d.camera()["state"] == "recording" and len(mine()) == 1, d.camera())
        check("Program's encoder is still the one it began with", set(d.encoders()) - set(mine()) == others)
        desk = d.desk()
        row, skipped = desk["lanes"][0], desk["skipped"]
        d.last = [d.recorders()[0], None, dict(row, repeated=row["gaps"])]
        code, seconds, log = d.end()
    finally:
        sender.kill()
        sender.wait()
        # The next case cannot begin beside this daemon.
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
    check("the daemon ends in order", code == 0, "%s after %.1f s" % (code, seconds))
    parts, holes, told = judge("the camera", d, CAMERA, log, whole=d.record)
    check("the camera's take goes on in a second and a third file", len(parts) == 3, parts)
    check("each cut of the camera is told once, with its true reason", re.findall(r"FREEMIXD_ISO_CUT.*reason=([a-z_]+)", log) == ["fell_behind", "ffmpeg_exited"], re.findall(r"FREEMIXD_ISO_CUT.*", log))
    # `skipped` is told for the whole take, not for the holes. So a loss that is not told can still hide here, if it is no longer than the
    # ticks in the holes for which the camera itself had no new picture: a handful in 12 s, and never more than `skipped` and 3.
    fewest, most, missing = sum(h[0] for h in holes), sum(h[1] for h in holes), row.get("missing", 0)
    check("the camera's holes are what is told", len(holes) == 2 and len(told) == 2 and max(fewest, most - skipped) - 3 <= missing <= most + 3 and all(h[1] >= t - 3 for h, t in zip(holes, told)), (holes, told, missing, "skipped %d" % skipped))


def full():
    """The disk is full, the recording ends, room is made: a start is a start again."""
    room = os.environ.get("SMALL_DISK")
    if not room:
        print("NOT RUN: starting again after a full disk needs a small disk")
        return
    try:
        show.BUNDLE = movie_bundle("room", {"Media": {"asset_uri": "asset://movie.mp4"}}, WORK + "/movie.mp4", MOVIE, (640, 360))
        d = Daemon("--record-program-2", room + "/b.mp4")
        note(runs_as(d.p.pid))
        d.until("both recorders run", lambda: running(d), 20)
        # Long enough for something to be on the disk.
        time.sleep(6)
        with open(room + "/fill", "wb") as f:
            os.posix_fallocate(f.fileno(), 0, 400 << 20)
        d.until("the full disk ends the recording", lambda: d.recorders()[1]["state"] == "failed", 30)
        check("and says so", (d.recorders()[1].get("failure") or {}).get("code") in ("DiskFull", "disk_full"), d.recorders()[1].get("failure"))
        r = d.cli("record", "start", "2", "--wait")
        check("while it is full, a start is refused with the reason", r.returncode != 0 and "space" in r.stderr + r.stdout, (r.stderr + r.stdout).strip()[:200])
        os.remove(room + "/fill")
        time.sleep(1)
        r = d.cli("record", "start", "2", "--wait")
        check("with room again, a start starts", r.returncode == 0, (r.stderr + r.stdout).strip()[:200])
        time.sleep(4)
        check("both recorders record", running(d), [(x["state"], x.get("fault")) for x in d.recorders()])
        sample, line = d.told(2)
        check("the new take is told without the gaps of the one before", (sample.get("take") or {}).get("number", 0) > 1 and (sample.get("gaps") or {}).get("missing", 0) == 0 and " cut_by=" not in line, (sample, line))
        code, seconds, log = d.end()
        check("the daemon ends in order", code == 0, "%s after %.1f s" % (code, seconds))
        check("what was recorded before is kept", len(glob.glob(room + "/b*.mp4")) == 2, sorted(os.listdir(room)))
        for path in glob.glob(room + "/b*.mp4"):
            check("%s plays" % os.path.basename(path), lengths(path) is not None)
    finally:
        for d in show.DAEMONS:
            if d.p.poll() is None:
                d.p.kill()
                d.p.wait()


def load():
    cores, hogs, seconds = (int(os.environ.get(k, v)) for k, v in (("LATE_CORES", 4), ("LATE_HOGS", 16), ("LATE_SECONDS", 60)))
    mine = sorted(os.sched_getaffinity(0))[:cores]
    for n in range(1, int(os.environ.get("LATE_RUNS", 3)) + 1):
        d = start((1920, 1080))
        d.until("both recorders run", lambda: running(d), 40)
        time.sleep(5)
        for pid in [d.p.pid] + d.encoders():
            subprocess.run(["taskset", "-a", "-c", "-p", ",".join(map(str, mine)), str(pid)], stdout=subprocess.DEVNULL)
        busy = [subprocess.Popen([sys.executable, "-c", "while True: pass"], preexec_fn=lambda: os.sched_setaffinity(0, mine)) for _ in range(hogs)]
        states = []
        try:
            end = time.time() + seconds
            while time.time() < end:
                try:
                    now = [r["state"] for r in d.recorders()]
                    if not states or states[-1] != now:
                        states.append(now)
                except OSError:
                    pass
                time.sleep(0.5)
        finally:
            for b in busy:
                b.kill()
                b.wait()
        time.sleep(25)
        d.last = d.recorders()
        note("run %d: states %s" % (n, states))
        name = "run %d" % n
        check(name + ": both recorders record once the load is over", running(d), [(r["state"], r.get("fault")) for r in d.last])
        code, took, log = d.end()
        check(name + ": the daemon ends in order", code == 0, "%s after %.1f s" % (code, took))
        for line in re.findall(r"FREEMIXD_RECORDER_[CP]\S+.*|freemixd: recorder \d.*", log):
            note(line.replace("\t", " "))
        for slot in (1, 2):
            parts, holes, told = judge("%s, recorder %d" % (name, slot), d, slot, log, False)
            missing = d.last[slot - 1].get("missing", 0)
            # The movie's own reader starves too, so here its pictures do not tell the time of the show. The show's counter does.
            frame = int((re.findall(r"FREEMIXD_TELEMETRY.*\tframe=(\d+)", log) or ["0"])[-1])
            held = sum(n for _, n in parts)
            check("%s, recorder %d: the files cover the show but for what is told" % (name, slot), bool(parts) and abs(held + missing - frame) <= 5,
                  "%d in %d files + %d missing, of %d frames of the show" % (held, len(parts), missing, frame))
        for path in glob.glob(d.stem[0] + "*") + glob.glob(d.stem[1] + "*"):
            os.remove(path)


try:
    if sys.argv[1] == "load":
        load()
    else:
        alone(stopped)
        judge_can_fail()
        alone(waiting)
        alone(camera)
        alone(full)
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS recorder_late")
sys.exit(1 if show.FAILED else 0)
