"""The cases of schedule_restart.sh: run, kill, start again, judge.

Everything runs in real time. What is scaled down is the material: clips of 1.3 to 2.7 s instead of minutes.
The judge knows only the clips, the list, the wall times of the starts and the moments of the kills."""
import json, os, secrets, signal, socket, statistics, subprocess, sys, time, urllib.request
from datetime import datetime, timezone
from zoneinfo import ZoneInfo
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from schedule_media import Clip, read_beeps, read_pictures

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
BUNDLE = WORK + "/show.freemix"
ADMIN, OPERATOR, VIEWER = (secrets.token_hex(32) for _ in range(3))
FPS, ITEMS, CLIPS = 30, 210, 30
# A new daemon's reader opens and seeks its movie while the show clock already runs: the picture is that much behind.
OPENING = 0.4
# The end of a movie is known when its last frame is out; the next take follows some pictures later.
STAND_LIMIT = 5
# How far from its time an item that was joined late may end. schedule_late.sh measured two sets of 30 starts on a machine of its
# own: p50 0.076 and 0.071 s, p95 0.125 and 0.130 s, worst 0.132 and 0.149 s. A reader opens in 0.2 to 0.23 s, and that is caught
# up whole. What is left is one to two pictures of the show's count, one or two of the clip's, and up to 0.05 s of this measurement.
LATE_LIMIT = 0.2
FAILED, DAEMONS, STANDS, SETTLED = [], [], [], []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail) if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def note(text):
    print("  " + text, flush=True)


def ports(n):
    held = [socket.socket() for _ in range(n)]
    for s in held:
        s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


# ------------------------------------------------------------------ the show

class Entry:
    def __init__(self, number, clip):
        self.id, self.clip = number, clip
        self.fade = 10 if number % 5 == 0 else 0
        self.card = number % 13 == 0  # a still card of a fixed length between the clips
        self.seconds = 20 / FPS if self.card else clip.seconds

    def word(self):
        effect = "fade:%d" % self.fade if self.fade else "cut"
        if self.card:
            return "%d:1:20:%s" % (self.id, effect)
        return "%d:%d:%d:%s:media" % (self.id, 100 + self.clip.number, 60, effect)


def build_show():
    os.makedirs(BUNDLE + "-clips")
    clips = [Clip(n, BUNDLE + "-clips") for n in range(CLIPS)]
    subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(BUNDLE + "/assets/clips", exist_ok=True)
    with open(BUNDLE + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": 320, "height": 180}, rate=rate)
    sample_input = next(i for i in p["inputs"] if i["id"]["value"] == 1)
    sample_input["kind"] = "Color"
    sample_strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for clip in clips:
        name = "clips/clip%02d.mp4" % clip.number
        os.replace(clip.path, BUNDLE + "/assets/" + name)
        row = json.loads(json.dumps(sample_input))
        row.update(id={"value": 100 + clip.number}, name="Clip %02d" % clip.number, kind={"Media": {"asset_uri": "asset://" + name}})
        p["inputs"].append(row)
        strip = json.loads(json.dumps(sample_strip))
        strip["input"] = {"value": 100 + clip.number}
        p["input_audio_strips"].append(strip)
    # Only what is on air is heard, also while a new daemon plays every movie once.
    p["automix"].update(enabled=True, master_afv=True)
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    with open(BUNDLE + "/project.json", "w") as f:
        json.dump(whole, f)
    # Neighbours differ, and so do the pairs of neighbours of each round.
    order = [clips[(i * [7, 11, 13, 17, 19, 23, 29][i // CLIPS % 7] + i // CLIPS) % CLIPS] for i in range(ITEMS)]
    return [Entry(i + 1, order[i]) for i in range(ITEMS)]


# ------------------------------------------------------------------ the daemon

class Daemon:
    def __init__(self, *more):
        self.number = len(DAEMONS) + 1
        self.http, self.control = ports(2)
        self.record = "%s/run%d.mp4" % (WORK, self.number)
        self.log = "%s/daemon%d.log" % (WORK, self.number)
        self.seen = []  # (wall time, record of `playlist list`)
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN)
        os.makedirs(env["HOME"], exist_ok=True)
        self.begun = time.time()
        with open(self.log, "w") as out:
            self.p = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--native-media", "--port", str(self.http), "--control-listen", "127.0.0.1:%d" % self.control,
                                       "--record-program", self.record, "--record-on-start", *more], stdin=subprocess.DEVNULL, stdout=out, stderr=out, env=env)
        DAEMONS.append(self)
        while self.state() is None:
            if self.p.poll() is not None or time.time() - self.begun > 60:
                with open(self.log) as f:
                    print(f.read()[-3000:])
                check("daemon %d starts" % self.number, False)
                finish()
            time.sleep(0.05)
        self.ready = time.time()
        note("daemon %d answers %.2f s after its start" % (self.number, self.ready - self.begun))

    def cli(self, *words, token=None):
        env = dict(os.environ, FREEMIX_CONTROL_TOKEN=token or ADMIN)
        return subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % self.control, *words], capture_output=True, text=True, env=env, timeout=20)

    def state(self):
        before = time.time()
        r = self.cli("playlist", "list", "--json", token=VIEWER)
        if r.returncode != 0:
            self.why = r.stderr
            return None
        d = json.loads(r.stdout)
        d["wall"] = (before + time.time()) / 2
        d["slack"] = (time.time() - before) / 2
        s = d["playlist"]["state"]
        d["entry"], d["offset"], d["take"] = 0, 0, 0
        if isinstance(s, dict) and "Playing" in s:
            play = s["Playing"]
            d["entry"], d["take"] = play["entry"], play.get("take", 0)
            d["offset"] = d["frame"] - play["started_frame"] + (d["playlist"].get("joined_frames") or 0)
        d["state"] = s if isinstance(s, str) else next(iter(s))
        self.seen.append(d)
        return d

    def watch(self, until):
        while time.time() < until:
            self.state()
            time.sleep(max(0, min(0.2, until - time.time())))

    def kill(self):
        self.p.send_signal(signal.SIGKILL)
        self.p.wait()
        self.ended = time.time()
        return self.ended


def finish():
    for d in DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
    if FAILED:
        print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)))
        sys.exit(1)
    print("PASS schedule_restart")
    sys.exit(0)


def start_word(number, at, zone, *options):
    """One dated start at the whole second `at`, as an operator in `zone` writes it."""
    return ",".join([datetime.fromtimestamp(at, timezone.utc).astimezone(ZoneInfo(zone)).strftime("%Y-%m-%dT%H:%M:%S"), zone, "id=%d" % number, *options])


# ------------------------------------------------------------------ the judge

class Item:
    """One unbroken run of a clip's pictures in a recording. Times are seconds in the recording."""
    def __init__(self, clip, frame, at):
        self.clip, self.first, self.last, self.begin, self.end = clip, frame, frame, at, at
        self.reached = at  # when `last` was first seen; it may stand until `end`


class Start:
    def __init__(self, number, at, entry, zone, *options):
        self.id, self.at, self.entry, self.options = number, at, entry, options
        self.word = start_word(number, at, zone, *(["entry=%d" % entry] if entry > 1 else []), *options)


def items_of(pictures):
    out = []
    for n, p in enumerate(pictures):
        if p is None:
            continue
        clip, frame = p
        t = n / FPS
        if out and out[-1].clip == clip and frame >= out[-1].last and t - out[-1].end < 0.5:
            if frame > out[-1].last:
                out[-1].last, out[-1].reached = frame, t
            out[-1].end = t
        else:
            out.append(Item(clip, frame, t))
    return out


def place(entries, first, gone):
    """The entry on air `gone` seconds after entry `first` started, and how far into it."""
    at = first
    while at <= len(entries) and gone >= entries[at - 1].seconds:
        gone -= entries[at - 1].seconds
        at += 1
    return at, gone


def read_recording(d, entries):
    pictures = read_pictures(whole_film(d.record))
    d.beeps, d.sound = read_beeps(d.record)
    d.items, d.length = items_of(pictures), len(pictures) / FPS
    # Each answer of the daemon names the item on air and its place in it. That puts the recording on the wall clock.
    offsets = []
    for s in d.seen:
        if s["state"] != "Playing" or entries[s["entry"] - 1].card:
            continue
        e, want = entries[s["entry"] - 1], s["offset"] / FPS
        for i in d.items:
            lo, hi = i.first / float(e.clip.rate), i.last / float(e.clip.rate)
            if i.clip == e.clip.number and lo <= want <= hi:
                offsets.append(s["wall"] - (i.begin + want - lo))
    # The same clip airs more than once: the true origin is where most answers agree.
    best = max(offsets, key=lambda o: sum(abs(o - x) < 0.1 for x in offsets), default=None)
    near = sorted(o for o in offsets if abs(o - best) < 0.1) if best is not None else []
    d.origin = statistics.median(near) if len(near) > 2 else None
    d.answers = len(near)


def judge_order(daemons, entries, starts):
    """Walks every recording item by item against the list, the wall times and the kills."""
    report, wrong, done = [], [], {}
    boundaries, offs = [], []
    before = None  # (entry, seconds into it, wall time) at the last kill
    for d in daemons:
        if d.origin is None:
            wrong.append("run %d: its recording cannot be placed" % d.number)
            continue
        current, previous = None, None
        for n, i in enumerate(d.items):
            clip = next(e.clip for e in entries if e.clip.number == i.clip)
            rate = float(clip.rate)
            wall = d.origin + i.begin
            into = i.first / rate
            began = wall - into  # when its first picture was due
            why = ""
            if current is None:
                late = [s for s in starts if "skip" not in s.options and (before is None or s.at > before[2]) and s.at <= wall + 0.2]
                if late:
                    s = late[-1]
                    # Up to a second late counts as on time: the entry then starts at its beginning.
                    takes = [x for x in d.seen if x["state"] == "Playing" and x["entry"] >= s.entry]
                    prompt = bool(takes) and takes[0]["entry"] == s.entry and not takes[0]["playlist"].get("joined_frames")
                    entry, gone = (s.entry, 0.0) if prompt else place(entries, s.entry, wall - s.at)
                    if entries[entry - 1].card:
                        entry, gone = entry + 1, 0.0
                    ok = -OPENING < into - gone < 0.15
                    # Within the tolerance of an item's edge the neighbour is right too.
                    if entries[entry - 1].clip.number != i.clip:
                        for near in (-OPENING, 0.15):
                            other, rest = place(entries, s.entry, wall - s.at + near)
                            if entries[other - 1].clip.number == i.clip and not entries[other - 1].card:
                                entry, gone = other, rest
                                ok = abs(rest - into) < 0.15
                    offs.append((s.id, into - gone))
                    if not prompt and not i.first == i.last:
                        # By the end of the item it has made up for the opening of its reader.
                        behind = d.origin + i.reached - i.last / rate - (wall - gone)
                        SETTLED.append(behind)
                        if abs(behind) > LATE_LIMIT:
                            wrong.append("run %d: the item joined late ends %.2f s behind its time" % (d.number, behind))
                    why = "start %d, %.2f s late: entry %d at %.2f s (due: %.2f)" % (s.id, wall - s.at, entry, into, gone)
                else:
                    entry, gone, when = before
                    ok = gone - 1.35 <= into <= gone + 0.15 if entries[entry - 1].clip.number == i.clip else False
                    why = "resumes entry %d at %.2f s; it was killed at %.2f s" % (entry, into, gone)
                    # Killed within a frame or two of its end, on a card or as the next one began: the next one is right.
                    left = entries[entry - 1].seconds - gone
                    if not ok:
                        for other in (entry - 1, entry + 1, entry + 2):
                            e = entries[other - 1]
                            if e.clip.number == i.clip and not e.card and (other > entry and into < 0.6 and (left < 0.2 or entries[entry - 1].card) or other < entry and gone < 1.0 and e.seconds - into < 1.35):
                                entry, ok = other, True
                                why = "goes on with entry %d at %.2f s; entry %d was killed at %.2f of %.2f s" % (other, into, before[0], gone, entries[before[0] - 1].seconds)
                                break
                report.append("run %d %s" % (d.number, why))
                if not ok:
                    wrong.append("run %d begins wrong: clip %d at %.2f s; %s" % (d.number, i.clip, into, why))
            else:
                hit = [s for s in starts if "skip" not in s.options and "wait" not in s.options and abs(began - s.at) < 0.2]
                waits = [s for s in starts if "wait" in s.options and d.origin + previous.begin < s.at <= wall]
                if hit or waits:
                    s = (hit or waits)[0]
                    entry = s.entry
                    offs.append((s.id, began - s.at if hit else 0.0))
                    report.append("run %d start %d: entry %d %.3f s after its wall time%s" % (d.number, s.id, entry, began - s.at, " (it waited for the item on air)" if waits else ""))
                    if waits and previous.last < previous_clip.frames - 2:
                        wrong.append("start %d cut the item it had to wait for" % s.id)
                else:
                    entry = current + 1
                    if entries[entry - 1].card:
                        entry += 1
                    # The one before it ran to its end, and nothing but a card or a fade lies between.
                    if previous.last < previous_clip.frames - 2:
                        wrong.append("run %d: entry %d stopped at frame %d of %d" % (d.number, current, previous.last, previous_clip.frames))
                    hole = i.begin - previous.end - 1 / FPS
                    room = (20 / FPS if entry == current + 2 else 0) + (entries[entry - 1].fade + 0.5) / FPS + (entries[entry - 2].fade / FPS if entry == current + 2 else 0) + 2 / FPS
                    boundaries.append(hole)
                    if hole > room:
                        wrong.append("run %d: %.2f s without a picture before entry %d" % (d.number, hole, entry))
                if entries[entry - 1].clip.number != i.clip:
                    wrong.append("run %d at %.2f s: clip %d frames %d-%d is on air, not entry %d (clip %d)" % (d.number, i.begin, i.clip, i.first, i.last, entry, entries[entry - 1].clip.number))
                    entry = next((k for k in range(current, len(entries) + 1) if entries[k - 1].clip.number == i.clip and not entries[k - 1].card), entry)
                if i.first > (entries[entry - 1].fade + 2) * rate / FPS + 1:
                    wrong.append("run %d: entry %d begins at frame %d" % (d.number, entry, i.first))
            spent = (i.last - i.first) / rate
            if abs((i.reached - i.begin) - spent) > 0.15:
                wrong.append("run %d: entry %d shows %.2f s of its clip in %.2f s" % (d.number, entry, spent, i.reached - i.begin))
            # Its last picture stands only under the fade that follows, or when the list is over.
            stands = i.end - i.reached
            if entry < len(entries) and n + 1 < len(d.items) and not entries[entry].fade and not entries[entry].card:
                STANDS.append(round(stands * FPS))
            if entry < len(entries) and round(stands * FPS) > entries[entry].fade + STAND_LIMIT:
                wrong.append("run %d: entry %d stands on its last picture for %.2f s" % (d.number, entry, stands))
            done.setdefault(entry, []).append((d.number, into, i.last / rate))
            current, previous, previous_clip = entry, i, clip
        before = d.last
    for entry, parts in sorted(done.items()):
        for a, b in zip(parts, parts[1:]):
            again = a[2] - b[1]
            if a[0] == b[0] or b[0] != a[0] + 1 or again > 1.35:
                wrong.append("entry %d is on air twice: %s" % (entry, parts))
    return report, wrong, done, boundaries, offs


def judge_sound(d, entries, clips):
    """How far each beep in the recording is from the picture it belongs to, in seconds."""
    out, stray = [], []
    for b in d.beeps:
        best = None
        for i in d.items:
            rate = float(clips[i.clip].rate)
            if i.begin - 0.4 <= b <= i.end + 0.1:
                place_in = i.first / rate + b - i.begin
                off = min((place_in - (0.25 + k) for k in range(3)), key=abs)
                if best is None or abs(off) < abs(best):
                    best = off
        if best is None or abs(best) > 0.2:
            stray.append(round(b, 2))
        else:
            out.append(best)
    return out, stray


def kill_at(d, entries, when, name):
    d.watch(when)
    d.kill()
    s = [x for x in d.seen if x["wall"] <= d.ended][-1]
    entry, gone = s["entry"], s["offset"] / FPS + d.ended - s["wall"]
    if entry:
        entry, gone = place(entries, entry, gone)
    d.last = (entry, gone, d.ended)
    note("killed %s: entry %d at %.2f of %.2f s" % (name, entry, gone, entries[entry - 1].seconds))


def when_entry(d, entries, fits, offset, limit=12):
    """The wall time at which the next entry that `fits` is `offset` seconds in (from its end if negative)."""
    until = time.time() + limit
    while time.time() < until:
        s = d.state()
        if s["state"] == "Playing":
            at = s["wall"] - s["offset"] / FPS
            for entry in range(s["entry"], min(s["entry"] + 6, len(entries))):
                e = entries[entry - 1]
                target = at + (offset if offset >= 0 else e.seconds + offset)
                if fits(entry, e) and target > time.time() + 0.45 and entry - s["entry"] <= 1:
                    return target
                at += e.seconds
        time.sleep(0.05)
    check("an entry to kill the daemon in", False)
    finish()


def main():
    began = time.time()
    entries = build_show()
    clips = {e.clip.number: e.clip for e in entries}
    note("%d clips of %.2f to %.2f s at %s frames/s, %d items, %.0f s in all, made in %.1f s" % (
        len(clips), min(c.seconds for c in clips.values()), max(c.seconds for c in clips.values()),
        "/".join(sorted({"%.2f" % float(c.rate) for c in clips.values()})), len(entries), sum(e.seconds for e in entries), time.time() - began))
    d = Daemon()
    r = d.cli("playlist", "set", "off", *[e.word() for e in entries])
    check("the daemon takes a list of %d items" % ITEMS, r.returncode == 0, r.stderr.strip()[:300])
    zero = int(time.time()) + 5
    a, b, c, skipped, e, f = starts = [
        Start(1, zero, 1, "Europe/Madrid"), Start(2, zero + 34, 60, "America/New_York"),
        Start(3, zero + 50, 110, "Asia/Kolkata"), Start(4, zero + 52, 150, "UTC", "skip"),
        Start(5, zero + 72, 160, "Australia/Lord_Howe", "wait"), Start(6, zero + 84, 190, "America/St_Johns", "overlap")]
    r = d.cli("playlist", "times", "set", *[s.word for s in starts])
    check("the daemon takes six dated starts in six time zones", r.returncode == 0, (r.stdout + r.stderr).strip()[:300] if r.returncode else "")
    plain = lambda n, x: not x.card and not x.fade and not entries[n].card
    d.watch(a.at + 3.2)
    kill_at(d, entries, when_entry(d, entries, plain, 0.75), "in the middle of an item")
    d = Daemon()
    d.watch(time.time() + 3)
    kill_at(d, entries, when_entry(d, entries, lambda n, x: plain(n, x) and not entries[n].fade, -0.01), "at a boundary")
    d = Daemon()
    d.watch(time.time() + 1)
    kill_at(d, entries, when_entry(d, entries, lambda n, x: x.fade and not x.card, 0.17), "during a transition")
    d = Daemon()
    kill_at(d, entries, b.at - 1.2, "1.2 s before start 2")
    d = Daemon()
    kill_at(d, entries, c.at - 1.5, "1.5 s before start 3, and left down until 6 s after it")
    time.sleep(max(0, c.at + 6 - time.time()))
    d = Daemon()
    d.watch(c.at + 11)
    missed = (d.seen[-1]["playlist"].get("times") or {}).get("missed", [])
    check("the start that may only be on time is reported as missed, not started late", missed == [4], missed)
    kill_at(d, entries, f.at + 0.6, "0.6 s after start 6")
    d = Daemon()
    d.watch(time.time() + sum(x.seconds for x in entries[189:]) + 1)
    until = time.time() + 15
    while d.state()["state"] != "Finished" and time.time() < until:
        time.sleep(0.2)
    check("the list ends by itself", d.seen[-1]["state"] == "Finished", d.seen[-1]["state"])
    time.sleep(1)
    d.p.terminate()
    d.p.wait(20)
    d.ended = time.time()
    d.last = None
    note("the show took %.0f s, with %d daemons" % (time.time() - DAEMONS[0].begun, len(DAEMONS)))

    for d in DAEMONS:
        read_recording(d, entries)
        down = d.begun - DAEMONS[d.number - 2].ended if d.number > 1 else 0
        note("run %d: %.1f s recorded, %d items, first picture %.2f s after its start, last %.2f s before its end; down %.2f s before it" % (
            d.number, d.length, len(d.items), (d.origin or 0) - d.begun, d.ended - (d.origin or 0) - d.length, down))
    report, wrong, done, holes, offs = judge_order(DAEMONS, entries, starts)
    for line in report:
        note(line)
    for line in wrong[:25]:
        note("WRONG " + line)
    check("the right item is on air at the right place, each once, in every recording", not wrong, "%d items of %d were on air" % (len(done), ITEMS))
    # Start 6 lies in the seconds that its killed daemon had not written yet.
    sixth = sorted({round(x["wall"] - x["offset"] / FPS - f.at, 3) for x in DAEMONS[5].seen if x["state"] == "Playing" and x["entry"] == f.entry})
    on_time = bool(sixth) and max(map(abs, sixth)) < 0.15
    check("no timed start is lost or doubled", sorted(x[0] for x in offs) == [1, 2, 3, 5] and on_time,
          "from its place by the wall clock: %s; start 6, from the daemon's answers: %s" % (", ".join("start %d %+.3f s" % x for x in offs), ", ".join("%+.3f s" % x for x in sixth)))
    check("items follow each other without a hole", max(holes, default=9) < 1.1, "longest without a readable picture %.3f s (cards and fades)" % max(holes, default=9))
    note("at the end of the item that was joined late it is %s behind its time by the wall clock" % ", ".join("%.3f s" % x for x in SETTLED))
    note("extra pictures that a clip's last frame stands at a plain cut (limit %d): %s" % (STAND_LIMIT, ", ".join("%d in %d cuts" % (k, STANDS.count(k)) for k in sorted(set(STANDS)))))
    sound, stray = [], []
    for d in DAEMONS:
        good, bad = judge_sound(d, entries, clips)
        sound += good
        stray += ["run %d: %.2f" % (d.number, x) for x in bad]
    spread = sorted(sound)
    check("picture and sound stay together", len(sound) > 60 and not stray and max(map(abs, sound)) < 0.09,
          "%d beeps, sound %.0f to %.0f ms after the picture, median %.0f ms; without a picture: %s" % (len(sound), spread[0] * 1000, spread[-1] * 1000, statistics.median(spread) * 1000, stray[:8]))
    # A crash loses at most what the recorder had not written, and nothing else.
    lost = [d.ended - d.origin - d.length for d in DAEMONS if d.origin]
    check("a crash costs a recording only the two-second piece that was not yet written", max(lost) < 3.2, "at most %.2f s" % max(lost))
    # Those seconds are in no recording. What the daemon answered then has to be the list, going on without a jump.
    jumps, tail = [], 0
    for d in DAEMONS:
        first = {d.seen[0]["take"]}  # the item its reader opens for
        for x, y in zip(d.seen, d.seen[1:]):
            if x["state"] != "Playing" or y["state"] != "Playing" or any(x["wall"] - 0.1 <= s.at <= y["wall"] + 0.1 for s in starts) or e.at <= y["wall"] <= e.at + 3:
                continue
            # Its first answers may still show the place it was killed at: no frame has run yet.
            due = [s for s in starts if "skip" not in s.options and d.number > 1 and DAEMONS[d.number - 2].ended < s.at < y["wall"] and s.at < d.begun + 3]
            if due and x["take"] == d.seen[0]["take"] and x["entry"] < due[-1].entry <= y["entry"]:
                first.add(y["take"])
                continue
            tail += d.origin is not None and y["wall"] > d.origin + d.length
            gone = x["offset"] / FPS + y["wall"] - x["wall"]
            near = [place(entries, x["entry"], max(0, gone + k)) for k in ((-0.25 if x["take"] not in first else -OPENING - 0.1), 0, 0.25)]
            if y["entry"] not in [n[0] for n in near] or (y["entry"] == near[1][0] and not near[1][1] - (0.25 if x["take"] not in first else OPENING + 0.1) < y["offset"] / FPS < near[1][1] + 0.25):
                jumps.append("run %d: entry %d at %.2f s, %.2f s later entry %d at %.2f s" % (d.number, x["entry"], x["offset"] / FPS, y["wall"] - x["wall"], y["entry"], y["offset"] / FPS))
    check("the daemon's own answers follow the list too", not jumps and tail > 20, "%d answers in the seconds without a recording; %s" % (tail, jumps[:6]))
    finish()


if __name__ == "__main__":
    try:
        main()
    finally:
        for one in DAEMONS:
            if one.p.poll() is None:
                one.p.kill()
