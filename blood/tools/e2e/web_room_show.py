"""A three-minute show run only from the control room in a browser, on the real freemixd with FFmpeg's sources, and the judgement of its recording.

Every picture of the three clips carries its source and frame number, and each clip has a tone of its own, so the
recording itself says when each cut came, how loud each source was, and which pictures were repeated or lost.
"""
import array, json, math, os, random, statistics, subprocess, threading, time, urllib.request
import web_daemon, web_room_note
from soak_media import FPS, RATE, codes, picture
from web_cdp import WORK, Failed, check, free_port, story, wait
from web_room_note import PATIENCE

SECONDS = int(os.environ.get("FM_ROOM_SECONDS", "180"))
# Cuts that did not wait for the disk: so many are needed to judge the frame of each.
CUTS = 10
CLIPS = os.path.join(os.path.dirname(WORK), "room-clips")
CAMERAS, STINGER = {10: 440, 11: 660, 12: 990}, 18
W, H = 1280, 720
random.seed(int(os.environ.get("FM_ROOM_SEED", "7")))


def make_clip(path, source, frames):
    if os.path.exists(path):
        return
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "320x180", "-r", str(FPS), "-i", "pipe:0",
                          "-f", "lavfi", "-i", "sine=frequency=%d:sample_rate=%d:duration=%r,volume=0.8,aformat=channel_layouts=stereo" % (CAMERAS[source], RATE, frames / FPS),
                          "-vf", "scale=%d:%d:flags=neighbor:in_range=tv:out_range=tv" % (W, H), "-c:v", "libx264", "-preset", "veryfast", "-b:v", "1500k", "-g", "30", "-pix_fmt", "yuv420p",
                          "-c:a", "aac", "-b:a", "128k", "-f", "mp4", path + ".part"], stdin=subprocess.PIPE)
    for n in range(frames):
        p.stdin.write(picture(source, n))
    p.stdin.close()
    if p.wait():
        raise Failed("cannot make " + path)
    os.rename(path + ".part", path)


class Show(web_daemon.Daemon):
    def __init__(self):
        self.hls, self.hls_port = os.urandom(32).hex(), free_port()
        self.record, self.live = os.path.join(WORK, "rec"), os.path.join(WORK, "hls")
        media = ["--native-media", "--record-program", self.record + "/show.mp4", "--allow-stream", "2", "--hls-listen", "127.0.0.1:%d" % self.hls_port]
        self.more_env = {"FREEMIXD_HLS_TOKEN": self.hls}
        os.makedirs(self.record)
        self.build(os.path.join(WORK, "daemon.freemix"))
        super().__init__(media=media, tls=os.environ.get("FM_ROOM_TLS") == "1")

    def make_title(self):
        self.agent("designs.create", {"title": "16", "name": "Lower third", "preset": "lower_third", "width": W, "height": H}, "edit")

    def build(self, bundle):
        os.makedirs(CLIPS, exist_ok=True)
        jobs = [threading.Thread(target=make_clip, args=("%s/%d.mp4" % (CLIPS, n), n, (SECONDS + 60) * FPS)) for n in CAMERAS]
        [j.start() for j in jobs]
        [j.join() for j in jobs]
        sting = CLIPS + "/stinger.mov"
        if not os.path.exists(sting):
            # Closes from the left, covers everything for 10 frames and opens again: 45 frames.
            subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "color=c=0x203080:s=%dx%d:r=30:d=1.5,format=yuva444p10le,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='1023*if(lt(N,17),lt(X,W*N/17),if(lt(N,28),1,gte(X,W*(N-28)/17)))'" % (W, H),
                            "-c:v", "prores_ks", "-profile:v", "4444", sting], check=True)
        subprocess.run([os.path.join(web_daemon.BIN, "freemix-cli"), "new", bundle, "--name", "Web show"], check=True, stdout=subprocess.DEVNULL, env=dict(os.environ, HOME=WORK))
        os.makedirs(bundle + "/assets/clips", exist_ok=True)
        with open(bundle + "/project.json") as f:
            whole = json.load(f)
        p = whole["project"]
        p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
        p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
        row, strip = p["inputs"][0], p["input_audio_strips"][0]
        for number, name, clip, end in [(n, "Camera %d" % n, "%d.mp4" % n, "Loop") for n in CAMERAS] + [(STINGER, "Stinger", "stinger.mov", "Hold")]:
            os.link("%s/%s" % (CLIPS, clip), "%s/assets/clips/%s" % (bundle, clip))
            p["inputs"].append(dict(json.loads(json.dumps(row)), id={"value": number}, name=name,
                                    kind={"Media": {"asset_uri": "asset://clips/" + clip, "playback": {"end_action": end}}}))
            p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": number}))
        p["main_mix"] = {"desired_program": {"value": 10}, "desired_preview": {"value": 11}}
        p["stingers"] = [{"slot": 1, "media_input": {"value": STINGER}, "preload": True, "cut_point_frames": 22, "audio_policy": "Muted", "missing_media_fallback": "Cut"}]
        p["cue_lists"] = [{"id": 1, "name": "Running order", "cues": [{"id": n, "name": "Cut %d" % n, "actions": ["Cut"], "auto_follow": False} for n in range(1, 61)]}]
        p["stream_targets"] = [{"id": 2, "name": "Web viewers", "protocol": "Hls", "endpoint": "hls://%s" % self.live, "backup_endpoint": None, "key": None, "output": {"value": 1},
                                "startup": "Stopped", "running": False, "video_bitrate_kbps": 2000, "reconnect_delay_ms": 500, "reconnect_attempts": 100, "srt_latency_ms": None, "srt_passphrase": None}]
        with open(bundle + "/project.json", "w") as f:
            json.dump(whole, f)

    def playlist(self):
        q = urllib.request.Request("http://127.0.0.1:%d/v1/hls/2/index.m3u8" % self.hls_port, headers={"Authorization": "Bearer " + self.hls})
        try:
            with urllib.request.urlopen(q, timeout=2) as r:
                return r.read().decode().count(".ts") or 1
        except OSError:
            return 0


class Room:
    """One operator at one page. Nothing here speaks to the show but through the page."""

    def __init__(self, show, browser, role, width, height, phone=False):
        self.show, self.page = show, browser.page(browser.context(), width, height, phone)
        show.enter(self.page, show.url + "/room?lang=en", role)
        self.page.open(show.url + "/room?lang=en")
        wait("the control room is live", 15, lambda: self.page.safe("!!document.querySelector('#room[data-link=live]')"))

    def state(self):
        return self.page.run("fetch('/room/state').then(r=>r.json())")

    def lit(self, number):
        return self.page.safe("document.querySelector('.tile[data-input=\"%d\"]').classList.contains('program')" % number)

    def free(self, css):
        web_room_note.idle(self.page)
        wait("%s is free" % css, 12, lambda: self.page.safe("(b=>b&&!b.hidden&&!b.dataset.off)(document.querySelector(%s))" % json.dumps(css)))

    def press(self, css, twice=False):
        """-> the receipt that the page got: operation, frame, revision, and whether the press waited for the disk."""
        self.free(css)
        web_room_note.arm(self.page)
        self.page.press(css)
        if twice:
            wait("it asks again", 3, lambda: self.page.run("document.querySelector(%s).classList.contains('armed')" % json.dumps(css)))
            self.page.press(css)
        return self.receipt(css)

    def refused(self, css):
        why = self.page.safe(web_room_note.SAID)
        if why:
            raise Failed("%s was refused: %s" % (css, why))

    def receipt(self, css):
        got, _ = wait("a receipt for %s" % css, PATIENCE, lambda: self.page.safe("document.getElementById('room').dataset.receipt") or self.refused(css))
        return dict(json.loads(got), waited=web_room_note.waited(self.page))

    def choose(self, name, value):
        self.page.run("(n=>{n.value=%s})(document.getElementById(%s))" % (json.dumps(str(value)), json.dumps(name)))

    def cue(self, to):
        self.press(".tile[data-input='%d']" % to)

    def ride(self, number, to):
        """Drags a fader over two seconds as the browser reports a drag, and lets it rest."""
        self.page.run("""(async()=>{const f=document.querySelector("[data-fader='strip-%d']"),from=Number(f.value);
            for(let i=1;i<=60;i++){f.value=from+(%d-from)*i/60;f.dispatchEvent(new Event('input',{bubbles:true}));await new Promise(r=>setTimeout(r,33));}})()""" % (number, to))
        want = to

        def there():
            now = self.state()
            row = next(s for s in now["sound"]["strips"] if s["key"] == "strip-%d" % number)
            return (now["view"]["frame"], row["db"]) if abs(row["at"] - want) <= 1 else None
        return wait("the level is there", PATIENCE, there, step=0.1)[0]


def tone(samples, begin, hz, count=4800):
    """Amplitude of one tone in dB over `count` samples."""
    part = samples[begin:begin + count]
    turn = 2 * math.pi * hz / RATE
    a = sum(v * math.cos(turn * n) for n, v in enumerate(part))
    b = sum(v * math.sin(turn * n) for n, v in enumerate(part))
    return 20 * math.log10(max(2 * math.hypot(a, b) / max(1, len(part)) / 32768, 1e-6))


def judge(show, cuts, others, rides, marks):
    files = [f for f in os.listdir(show.record) if f.endswith(".mp4")]
    check("there is one recording", len(files) == 1, files)
    path = os.path.join(show.record, files[0])
    seen = codes(path)
    check("the whole recording decodes", len(seen) > (SECONDS - 5) * FPS, "%d pictures, %.1f s" % (len(seen), len(seen) / FPS))
    # The recording does not say which frame of the show it begins with. The first cut does, and all others must agree.
    def change(near, to):
        spots = [n for n in range(max(1, near - 45), min(len(seen), near + 45)) if seen[n] and seen[n][0] == to and (seen[n - 1] is None or seen[n - 1][0] != to)]
        return min(spots, key=lambda n: abs(n - near), default=None)
    # A cut that waited for the disk may stand before it and go to the same source, so the place counts that most cuts agree with.
    starts = [n for n in range(1, len(seen)) if seen[n] and seen[n][0] == cuts[0][1] and seen[n - 1] and seen[n - 1][0] != cuts[0][1]]
    if not starts:
        raise Failed("the first cut is not in the recording")
    def fits(n):
        found = [(change(frame + n - cuts[0][0], to), frame + n - cuts[0][0]) for frame, to in cuts]
        return sum(at is not None and abs(at - near) <= 1 for at, near in found)
    offs, base = [], max(starts, key=fits) - cuts[0][0]
    for frame, to in cuts:
        at = change(frame + base, to)
        if at is None:
            raise Failed("the cut to %d at frame %d is not in the recording" % (to, frame))
        offs.append(at - frame - base)
    check("every cut is on its receipt's frame", max(offs) - min(offs) <= 1, "%d cuts, spread of %d frame" % (len(offs), max(offs) - min(offs)))
    wrong = [(frame, to) for frame, to in others if not any(c and c[0] == to for c in seen[frame + base:frame + base + 5])]
    check("autos, Stingers and cuts that waited for the disk end on their source", not wrong, "%d of them" % len(others))
    # Pictures of one source that did not count up by one, away from transitions and from the loop of a clip.
    held, gone, pairs, spots = 0, 0, 0, []
    for n, (a, b) in enumerate(zip(seen, seen[1:])):
        if a and b and a[0] == b[0]:
            pairs += 1
            step = b[1] - a[1]
            held += step == 0
            if step == 0 or 1 < step < 60:
                if spots and n - spots[-1][1] < 10:
                    spots[-1][1:] = [n, spots[-1][2] + 1]
                else:
                    spots.append([n, n, 1])
            gone += step - 1 if 1 < step < 60 else 0
    for start, end, count in spots:
        near = max([m for m in marks if m[0] + base <= start + 3], default=(0, "the start"))
        print("  info pictures %d to %d: %d repeated or lost, %.1f s after %s" % (start, end, count, (start - near[0] - base) / FPS, near[1]))
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", str(RATE), "-f", "s16le", "-"], capture_output=True, check=True).stdout
    samples = array.array("h", raw)
    level = lambda frame, hz: statistics.median(tone(samples, (frame + base) * RATE // FPS + k * 4800, hz) for k in range(3, 9))
    worst = 0
    for number, before, after, wanted in rides:
        hz = CAMERAS[number]
        got = level(after, hz) - level(before, hz)
        worst = max(worst, abs(got - wanted))
    # All three tones sound all the time, so a frame without any sound is a gap.
    size = RATE // FPS
    quiet = [n for n in range(5, len(samples) // size - 5) if max(map(abs, samples[n * size + size // 4:n * size + size * 3 // 4])) < 33]
    print("  info %d of %d frames without sound%s" % (len(quiet), len(samples) // size, ", first at %.1f s" % (quiet[0] / FPS) if quiet else ""))
    check("the levels follow the fader", worst < 1.0, "%d rides, at most %.2f dB off" % (len(rides), worst))
    check("few pictures are repeated or lost", (held + gone) <= pairs * 0.01, "%d repeated, %d lost of %d" % (held, gone, pairs))
    check("the sound has next to no gaps", len(quiet) * size <= len(samples) * 0.001, "%d frames" % len(quiet))
    return max(offs) - min(offs), held, gone, pairs, worst


def number(text):
    """'-12.0 dB' as the page writes it."""
    return float(text.replace("\u2212", "-").split()[0])


def run(browser, held):
    show = Show()
    held.append(show.stop)
    # Two operators at once: a tab behind another one would rest.
    browser.pages_as = "window"
    if show.tls:
        import web_webkit
        web_webkit.trust(show.ca, web_daemon.NAME)
    boss = Room(show, browser, "operator", 1366, 900)
    second = Room(show, browser, "graphics", 390, 844, True)
    wait("the Stinger is loaded", 60, lambda: boss.state()["view"]["stingers"][0]["ready"], step=0.3)
    wait("the clips play", 30, lambda: boss.page.safe("Number(document.getElementById('picture').dataset.count||0)>10"), step=0.1)

    print("on air")
    boss.press("[data-op=record][data-slot='1']")
    boss.press("[data-op=stream][data-slot='2']")
    wait("the page says that it records", 15, lambda: "Recording 0:" in boss.page.run("document.querySelector('[data-out=record-1] .now').textContent"))
    _, took = wait("the stream has viewers' files", 40, lambda: show.playlist(), step=0.2)
    check("a recording and an HLS stream started from the page", True, "stream after %.1f s" % took)
    boss.choose("aux", 1)
    boss.page.run("document.getElementById('aux').dispatchEvent(new Event('change',{bubbles:true}))")
    mix = next(s for s in boss.state()["sound"]["strips"] if s["key"] == "strip-10")
    web_room_note.idle(boss.page)
    web_room_note.arm(boss.page)
    boss.page.run("(f=>{f.value=640;f.dispatchEvent(new Event('input',{bubbles:true}))})(document.querySelector(\"[data-fader='strip-10']\"))")
    send = lambda: boss.page.run("fetch('/room/state?aux=1').then(r=>r.json()).then(s=>s.sound.strips.find(x=>x.key==='strip-10')).then(x=>Math.abs(x.at-640)<=1&&x.db)")
    try:
        sent, moved = wait("the send moves", PATIENCE, send)
    except Failed as why:
        raise Failed("%s; %s" % (why, web_room_note.fader(boss.page, "strip-10")))
    behind = web_room_note.waited(boss.page)
    check("the send moves within %.1f s, or the page says that it waits for the disk" % web_room_note.PROMPT, moved <= web_room_note.PROMPT or behind,
          "%.2f s%s; %s" % (moved, ", waited for the disk" if behind else "", web_room_note.fader(boss.page, "strip-10")))
    still = next(s for s in boss.state()["sound"]["strips"] if s["key"] == "strip-10")
    check("a fader moves the send to aux A and not the mix", still["at"] == mix["at"], "send %s, mix %s" % (sent, still["db"]))
    boss.choose("aux", 0)
    boss.page.press("#stats summary")
    rows, _ = wait("statistics", 8, lambda: boss.page.run("document.querySelectorAll('#stats li').length>10&&document.querySelectorAll('#stats li').length"))
    check("the statistics are there", "Processor" in boss.page.run("document.querySelector('#stats ul').textContent"), "%d lines" % rows)
    boss.page.press("#stats summary")
    began, cuts, others, rides, quick, seen_by, marks, slow, late = time.monotonic(), [], [], [], [], [], [], [], []
    program = boss.state()["view"]["program"]
    done, plan, lost = {}, [], False
    level = {n: number(next(s for s in boss.state()["sound"]["strips"] if s["key"] == "strip-%d" % n)["db"]) for n in CAMERAS}
    # A loaded machine cuts less often, so it gets a third more time for the cuts that are judged.
    while time.monotonic() - began < SECONDS or len(cuts) < CUTS and time.monotonic() - began < SECONDS * 4 / 3:
        if not plan:
            plan = ["cut", "cut", "auto", "cut", "ride", "stinger", "cut", "overlay", "cue"]
            random.shuffle(plan)
        what = plan.pop()
        done[what] = done.get(what, 0) + 1
        marks.append((boss.state()["view"]["frame"], what))
        if what in ("cut", "auto", "stinger", "cue"):
            to = random.choice([n for n in CAMERAS if n != program])
            if boss.state()["view"]["preview"] != to:
                boss.cue(to)
            if what == "cut":
                boss.free("[data-op=cut]")
                web_room_note.arm(boss.page)
                start = time.monotonic()
                boss.page.press("[data-op=cut]")
                wait("the show cuts", PATIENCE, lambda: show.status()["realized_program"] == to or time.monotonic() - start > 1 and boss.refused("[data-op=cut]"), step=0.002)
                took = (time.monotonic() - start) * 1000
                wait("the second operator sees it", 5, lambda: second.lit(to), step=0.01)
                there = (time.monotonic() - start) * 1000
                got = boss.receipt("[data-op=cut]")
                if got["waited"]:
                    # Its receipt names the frame of the late answer, not the frame of the cut.
                    slow.append(took)
                    late.append(there - took)
                    others.append((got["frame"], to))
                else:
                    quick.append(took)
                    seen_by.append(there)
                    cuts.append((got["frame"], to))
            else:
                boss.choose("ms", 1500 if what == "stinger" else random.choice([500, 1000]))
                if what == "auto":
                    boss.choose("kind", random.choice(["fade", "wipe", "slide"]))
                boss.press({"stinger": "[data-op=stinger]", "auto": "[data-op=auto]", "cue": "[data-op=cue-go]"}[what])
                end, _ = wait("it ends", 8, lambda: (lambda v: v["frame"] if v["program"] == to and v["total"] == 0 else None)(boss.state()["view"]), step=0.1)
                others.append((end + 5, to))
            program = to
            time.sleep(random.uniform(1.0, 2.0))
        elif what == "overlay":
            boss.choose("layer-1", 16)
            boss.press("[data-op=overlay-on][data-slot='1']")
            wait("the second operator sees the overlay", 5, lambda: "On air" in second.page.run("document.querySelector('[data-layer=\"1\"] .state').textContent"))
            time.sleep(1.5)
            boss.press("[data-op=overlay-off][data-slot='1']")
        else:
            one = random.choice(list(CAMERAS))
            before = boss.state()["view"]["frame"] - 40
            frame, said = boss.ride(one, random.choice([v for v in (450, 550, 650, 750) if abs(v - 600) > 20]))
            time.sleep(1.5)
            rides.append((one, before, frame, number(said) - level[one]))
            level[one] = number(said)
        if not lost and time.monotonic() - began > SECONDS / 2:
            lost = True
            marks.append((boss.state()["view"]["frame"], "the lost line"))
            print("  the line of the first operator fails for four seconds")
            boss.page.run("window.realFetch=window.fetch,window.fetch=()=>Promise.reject(new Error('test')),1")
            wait("the page says so", 6, lambda: boss.page.run("document.getElementById('room').dataset.link==='lost'"))
            was = show.status()["revision"]
            web_room_note.idle(boss.page)
            boss.page.press("[data-op=cut]")
            time.sleep(1)
            check("without a line nothing is sent, and the page says it", show.status()["revision"] == was and "Nothing was sent" in boss.page.run("document.getElementById('say').textContent"))
            start = time.monotonic()
            boss.page.run("window.fetch=window.realFetch,1")
            wait("the page is live again", 5, lambda: boss.page.run("document.getElementById('room').dataset.link==='live'"))
            back = time.monotonic() - start
            boss.page.open(show.url + "/room?lang=en")
            wait("a reload keeps the sign-in", 10, lambda: boss.page.safe("!!document.querySelector('#room[data-link=live]')"))
            check("the page comes back by itself, and after a reload", back < 2, "%.2f s" % back)
            was = show.status()["revision"]
            second.page.press("[data-op=cut]")
            said, _ = wait("the refusal", PATIENCE, lambda: web_room_note.said(second.page))
            check("the second operator may not switch, and reads why", "role" in said and show.status()["revision"] == was, said)
    time.sleep(1)
    check("the stream ran all the time", show.playlist() > 0)
    boss.press("[data-op=stream-stop][data-slot='2']", twice=True)
    boss.press("[data-op=record-stop][data-slot='1']", twice=True)
    wait("the page says that both stopped", 20, lambda: boss.page.run("[...document.querySelectorAll('[data-out=record-1] .now,[data-out=stream-2] .now')].every(n=>n.textContent.startsWith('Stopped'))"))
    check("both outputs stopped from the page", True, ", ".join("%d %s" % (v, k) for k, v in sorted(done.items())))
    if getattr(boss.page, "requests", None):
        boss.page.clean("first operator", faults=True)
    show.stop()
    print("  info %d of %d cuts waited for the project disk%s" % (len(slow), len(slow) + len(cuts), ", %.0f ms at most" % max(slow) if slow else ""))
    check("at least %d cuts did not wait, for the frames to be judged by" % CUTS, len(cuts) >= CUTS, "%d did not" % len(cuts))
    check("the disk is not too slow to judge: at most a quarter of the cuts waited", len(slow) * 4 <= len(slow) + len(cuts), "%d of %d" % (len(slow), len(slow) + len(cuts)))
    spread, held_, gone, pairs, worst = judge(show, cuts, others, rides, marks)
    every = quick + slow
    check("a click reaches Program at once", statistics.median(every) < 150, "median of all cuts %.0f ms, worst %.0f ms" % (statistics.median(every), max(every)))
    check("the second operator sees a cut within a second", max(seen_by) < 1000, "median %.0f ms, worst %.0f ms" % (statistics.median(seen_by), max(seen_by)))
    check("and one that waited within a second after it is on Program", max(late, default=0) < 1000, "worst %.0f ms" % max(late, default=0))
    return "%d s, %d cuts, click to Program median %.0f ms, a fader's move %.2f s%s" % (
        SECONDS, len(every), statistics.median(every), moved, " with a wait for the disk" if behind else "")


if __name__ == "__main__":
    story(run)
