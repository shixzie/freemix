"""The cases of reel_sound.sh. The judge knows the cameras' tones and the frame numbers in their pictures."""
import json, math, os, re, socket, sys, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

check = rx.check
CHOSEN = 102
LONG, SHORT = 60, 10  # Frames of an event: four long ones, and a hundred short ones.
FIRST = 91
# A sweep over each camera's tone, 250 Hz a second. 660 Hz has a whole number of waves in a picture, so the tone alone
# looks the same one picture later; the sweep never does.
rx.EXTRA = "+0.1*sin(2*PI*(1000*mod(t\\,8)+125*mod(t\\,8)*mod(t\\,8)))"


class Daemon(rx.Daemon):
    """All cameras have their own recording. Two are stored by replay itself as well."""

    def launch(self):
        path = self.bundle + "/project.json"
        whole = json.load(open(path))
        whole["project"]["replay"].update(sources=[{"value": 101}, {"value": CHOSEN}], retention_seconds=60)
        json.dump(whole, open(path, "w"))
        a = self.args
        i = a.index("--record-direct")
        a[i:i + 2] = ["--record-iso", f"103={self.dir}/rec/cam103.mp4"]
        a[a.index("--replay-audio") + 1] = "pitch"
        a += ["--allow-replay", str(CHOSEN)]
        super().launch()


def export(d, reel, name):
    """Seconds that the export took, or None. It may take long on a busy machine, so nothing is judged by time."""
    begun = time.time()
    if d.do("reel", "export", reel, f"/exports/{name}.mp4").returncode != 0:
        return None
    while time.time() < begun + 400:
        x = next(x for x in d.status("reel")["exports"] if x["destination"].endswith(f"/{name}.mp4"))
        if x["state"].lower() in ("completed", "failed", "cancelled"):
            return time.time() - begun if x["state"].lower() == "completed" else print("  ", x)
        time.sleep(0.2)


def heard(d, name, lengths, want, slow=()):
    """Each clip's tones against the wanted camera, or None for silence. The edges have a short blend. The clips in `slow` are
    pitch corrected: the tone is whole in every 20 ms, but its phase wanders, so over the whole clip it would seem too weak."""
    x, at, good, seen = rx.sound(f"{d.dir}/out/{name}.mp4"), 0, True, []
    for i, (n, cam) in enumerate(zip(lengths, want)):
        part = x[(at + 2) * 1600:(at + n - 2) * 1600]
        levels = {c: rx.tone(part, hz) for c, hz in rx.CAMS.items()}
        if i in slow and cam:
            # Two runs gave 0.16 to 0.19 for the whole clip. A pitch that is 1 % wrong gives nothing, and no piece shows it.
            good &= levels[cam] > 0.1
            # The 20 ms that are farthest from the camera's level.
            levels[cam] = max((rx.tone(part[k:k + 960], rx.CAMS[cam]) for k in range(0, len(part) - 959, 960)), key=lambda v: abs(v - rx.TONE_PEAK))
        good &= all(abs(v - rx.TONE_PEAK) < 0.03 if c == cam else v < 0.01 for c, v in levels.items())
        seen.append(" ".join("%.3f" % v for v in levels.values()))
        at += n
    return good and abs(len(x) - at * 1600) <= 1600, seen, x


def on_its_samples(x, live, at):
    """Whether a stretch of a movie is that of a camera's file from sample `at` on, and how far they are apart. One sample makes up to 0.028, one picture 0.10."""
    y = live[at:at + len(x)]
    off = math.sqrt(sum((a - b) ** 2 for a, b in zip(x, y)) / max(1, len(x)))
    return len(y) == len(x) > 0 and off < 0.04, off


def judge_place(name, x, movie_at, n, live, file_at):
    """All in pictures. The judge has to notice one picture too early or too late, or it says nothing."""
    part = x[(movie_at + 2) * 1600:(movie_at + n - 2) * 1600]
    good, off = on_its_samples(part, live, (file_at + 2) * 1600)
    check(name, good, f"differs by {off:.4f}")
    shifted = [on_its_samples(part, live, (file_at + 2 + k) * 1600) for k in (-1, 1)]
    check("  and the judge refuses it one picture earlier and later", not any(g for g, _ in shifted), " ".join(f"{o:.4f}" for _, o in shifted))


def status_ms(d, times=40):
    """The middle and the longest answer to a request for the reels, on a session that is open already."""
    text = open("pkgs/protocol/version.blood").read()
    version = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text)[1]) for k in ("major", "minor")}
    with socket.create_connection(("127.0.0.1", d.control), 20) as s:
        s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        f, out = s.makefile("rb"), []
        say = lambda kind, body: s.sendall((json.dumps({"Client": {"0": {kind: {"0": body}}}}, separators=(",", ":")) + "\n").encode())
        s.sendall(b"Bearer " + rx.TOKEN.encode() + b"\n")
        say("Handshake", {"protocol": version, "build": "e2e", "client_type": "Cli", "desired_role": "Admin", "resume_cursor": None})
        t = b""
        while b"Snapshot" not in t[:60]:
            t = f.readline()
            if not t:
                raise SystemExit("the daemon hung up before it sent the show")
        for i in range(times):
            time.sleep(0.05)
            begun = time.monotonic()
            say("ReelStatusRequest", {"request_id": f"ask-{i}"})
            while True:
                t = f.readline()
                if not t or time.monotonic() - begun > 20:
                    raise SystemExit("the daemon did not report its reels")
                if b"ReelStatus" in t[:60] and f"ask-{i}".encode() in t[:4000]:
                    break
            out.append((time.monotonic() - begun) * 1000)
    out.sort()
    return out[len(out) // 2], out[-1]


def refused(d, *words):
    r = d.cli(*words)
    return r.returncode != 0 and r.stderr + r.stdout


def main():
    os.makedirs(f"{rx.WORK}/music")
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    d = None
    try:
        time.sleep(3)
        d = Daemon("reel")
        end = time.time() + 40
        while len([f for f in d.session()["files"] if f["start"] is not None]) < 3:
            if time.time() > end:
                raise SystemExit("not all cameras are recorded")
            time.sleep(0.3)
        m = d.session()
        time.sleep(15)
        for i in range(2):
            check(f"event {i + 1} is made of the recordings", rx.capture(d, m, FIRST + 75 * i, LONG, list(rx.CAMS), f"rec{i}").returncode == 0)
        check("an event has camera 101 alone", rx.capture(d, m, FIRST, LONG, [101], "alone").returncode == 0)
        while d.cli("replay", "capture-last", 5).returncode != 0:
            if time.time() > end + 40:
                raise SystemExit("replay itself stored nothing: " + d.last.stderr[-300:])
            time.sleep(0.5)
        events = {e["name"]: e for e in d.status()["events"]}
        one, two, alone = (events[n]["id"] for n in ("rec0", "rec1", "alone"))
        own = max(e["id"] for e in events.values())
        lengths = [LONG, LONG, 150, 2 * LONG]
        clips = [f"{one}:101", f"{two}:102", f"{own}:101", f"{two}:103,speed=50"]
        check("the reel is made", d.do("reel", "create", "Sound", *clips).returncode == 0)
        row = d.status("reel")["reels"][0]
        reel = row["reel"]
        check("a new reel says nothing about sound", "sound" not in row and all("sound" not in c for c in row["clips"]), row)

        cases = [("angles", None, [101, 102, 101, 103])]
        check("the angles' reel is exported", export(d, reel, "angles") is not None)
        check("one camera's sound is chosen", d.do("reel", "sound", reel, CHOSEN).returncode == 0 and d.status("reel")["reels"][0].get("sound") == {"Input": {"input": CHOSEN}})
        check("its reel is exported", export(d, reel, "chosen") is not None)
        cases.append(("chosen", CHOSEN, [CHOSEN] * 4))
        check("one clip is silenced", d.do("reel", "clip", reel, "at:1", "sound", "off").returncode == 0 and [c.get("sound") for c in d.status("reel")["reels"][0]["clips"]] == [None, False, None, None])
        check("its reel is exported", export(d, reel, "clip") is not None)
        cases.append(("clip", CHOSEN, [CHOSEN, None, CHOSEN, CHOSEN]))
        # An event without the chosen camera.
        before = d.status("reel")["reels"][0]
        text = refused(d, "reel", "replace", reel, "Sound", *clips, f"{alone}:101")
        check("a clip without the chosen sound is refused, with its event and the way out", text and f"event {alone} has no sound of input {CHOSEN}" in text and "turn that clip's sound off" in text, text)
        check("and the reel is as it was", d.status("reel")["reels"][0] == before)
        check("with its sound off it is taken, and the reel keeps its choice", d.do("reel", "replace", reel, "Sound", *clips, f"{alone}:101,sound=off").returncode == 0
              and d.status("reel")["reels"][0].get("sound") == {"Input": {"input": CHOSEN}} and len(d.status("reel")["reels"][0]["clips"]) == 5)
        check("undo brings the old reel back", d.do("reel", "undo").returncode == 0 and d.status("reel")["reels"][0] == before)
        _, show = d.agent("show.get", {})
        _, read = d.agent("reels.get", {"reel": str(reel)})
        project = json.load(open(d.bundle + "/project.json"))["project"]["id"]["value"]
        code, said = d.agent("reels.setSound", {"project": str(project), "log": show.get("log"), "revision": show.get("revision"), "retryKey": "sound.off",
                                                "reel": str(reel), "fingerprint": read.get("fingerprint"), "sound": "off"})
        check("an agent reads the choice and turns the sound off", read.get("sound") == str(CHOSEN) and code == 0 and d.status("reel")["reels"][0].get("sound") == "Off", said)
        check("its reel is exported", export(d, reel, "off") is not None)
        cases.append(("off", None, [None] * 4))

        for i in range(100):
            if rx.capture(d, m, FIRST + 3 * i, SHORT, [101, CHOSEN], f"season {i:03d}").returncode != 0:
                check(f"short event {i} is saved", False)
                break
        check("100 events become one reel", d.do("reel", "build", "Season", "text=season").returncode == 0)
        season = max(d.status("reel")["reels"], key=lambda r: r["reel"])
        check("in the order of time", season["name"] == "Season" and len(season["clips"]) == 100 and [c["event"] for c in season["clips"]] == sorted(c["event"] for c in season["clips"]), len(season["clips"]))
        check("its sound and one of its clips are changed", d.do("reel", "sound", season["reel"], CHOSEN).returncode == 0 and d.do("reel", "clip", season["reel"], "at:50", "sound", "off").returncode == 0
              and d.do("reel", "clip", season["reel"], "at:99", "move", 0).returncode == 0)
        took = export(d, season["reel"], "season")
        check("the long reel is exported", took is not None, took and f"{took:.1f} s for {100 * SHORT} frames, load {os.getloadavg()[0]:.0f}")
        few = status_ms(d)
        for i in range(8):
            if d.do("reel", "create", f"Long {i}", *[f"{one if k % 2 else two}:{101 + k % 3}" for k in range(256)]).returncode != 0:
                check(f"long reel {i} is made", False)
                break
        many = status_ms(d)
        listed = d.status("reel")
        check("eight reels of 256 clips are reported as far as one line goes", 0 < len(listed["reels"]) < 8 and listed["library"]["reels"] == 10, listed.get("library"))
        print("  a request for the reels takes %.1f ms in the middle and %.1f ms at most with two reels, %.1f and %.1f ms with eight of 256 clips more" % (*few, *many))
        check("the daemon ends in order", d.stop() == 0)
        m = d.session()

        # The mode that a daemon has without a word about replay sound.
        i = d.args.index("--replay-audio")
        d.args[i:i + 2] = []
        d.args = [a.replace("/rec/cam", "/rec/again") for a in d.args]
        rx.Daemon.launch(d)
        check("without --replay-audio the sound is chosen again", d.do("reel", "sound", reel, CHOSEN).returncode == 0)
        check("its reel is exported", export(d, reel, "plain") is not None)
        check("the daemon ends in order again", d.stop() == 0)
        files = {f["role"]["Iso"]["input"]: f for f in m["files"]}
        shown = {name: rx.pictures(f"{d.dir}/out/{name}.mp4") for name, _, _ in cases}
        angles, at, parts = [101, 102, 101, 103], 0, []
        for n in lengths:
            parts.append((at, n))
            at += n
        for name, _, want in cases:
            good, seen, x = heard(d, name, lengths, want, slow=(3,))
            check(f"{name}: the clips have the sound of {want}", good, seen)
            cams_seen = [{p and p[0] for p in shown[name][a:a + n]} for a, n in parts]
            check(f"{name}: the pictures are those of the angles", len(shown[name]) == sum(lengths) and cams_seen == [{c} for c in angles] and shown[name] == shown["angles"], cams_seen)
            if name == "chosen":
                f = files[CHOSEN]
                live = rx.sound(f"{d.dir}/rec/{f['file']}")
                # The third clip is from replay's own store. Its first picture, of camera 101, says where in the session it lies.
                seen = rx.file_numbers(f"{d.dir}/rec/{files[101]['file']}")
                third = shown[name][parts[2][0]]
                places = [FIRST, FIRST + 75, files[101]["start"] + seen.index(third) if third in seen else None]
                for file_name, sound in (("chosen", x), ("plain", rx.sound(f"{d.dir}/out/plain.mp4"))):
                    for k, at in enumerate(places):
                        if file_name == "plain" and k == 1:
                            # The undo brought back the reel whose second clip is silenced.
                            part = sound[(parts[1][0] + 2) * 1600:(sum(parts[1]) - 2) * 1600]
                            check("plain: the silenced clip is silent here too", len(part) == (LONG - 4) * 1600 and max(map(abs, part)) < 0.001, "%.5f" % max(map(abs, part), default=9))
                            continue
                        if at is None:
                            check("the third clip's first picture is in its camera's file", False, third)
                            continue
                        judge_place(f"{file_name}: the sound of clip {k + 1} lies on the same samples as in the chosen camera's file", sound, *parts[k], live, at - f["start"])
                    if file_name == "plain":
                        # At half speed this mode plays an octave lower.
                        part = sound[(parts[3][0] + 2) * 1600:(sum(parts[3]) - 2) * 1600]
                        check("plain: the slow clip has the chosen sound an octave lower", abs(rx.tone(part, rx.CAMS[CHOSEN] / 2) - rx.TONE_PEAK) < 0.03, "%.3f" % rx.tone(part, rx.CAMS[CHOSEN] / 2))
        order = [99] + list(range(99))
        good, seen, _ = heard(d, "season", [SHORT] * 100, [None if i == 50 else CHOSEN for i in order])
        check("the long reel has the chosen sound in every clip but one", good, [s for s, i in zip(seen, order) if not s.split()[1].startswith("0.2")][:6])
        movie, live = rx.pictures(f"{d.dir}/out/season.mp4"), rx.file_numbers(f"{d.dir}/rec/{files[101]['file']}")
        zero = FIRST - files[101]["start"]
        same = sum(movie[k * SHORT:(k + 1) * SHORT] == live[zero + 3 * i:zero + 3 * i + SHORT] for k, i in enumerate(order)) if len(movie) == 100 * SHORT else 0
        check("the long reel has every picture of its 100 clips", same == 100, f"{same} clips the same, {len(movie)} pictures")
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    if rx.FAILED:
        print(f"FAIL {len(rx.FAILED)}: " + "; ".join(rx.FAILED))
        raise SystemExit(1)


main()
