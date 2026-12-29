"""The story behind group_daemon.sh.

Inputs 3, 5 and 6 play tones at three different faders and join a group; input 4 plays beside them and never does.
Each has an aux output of its own behind its fader, and each of those is a track of one file. So the tracks say to
the sample what the group did to each strip."""
from mute_daemon import *
from program_film import whole_film


BAND = {3: (1000, 0), 5: (750, -6000), 6: (1500, -12000)}
BESIDE, HZ = 4, 1200
GAIN = lambda millidb: 10 ** (millidb / 20000)


class Band(Studio):
    def shape(self, p):
        super().shape(p)
        folder = self.bundle + "/assets/clips"
        os.makedirs(folder, exist_ok=True)
        row = next(r for r in p["inputs"] if r["id"]["value"] == 1)
        row["kind"] = "Color"
        strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
        seconds = MUTES * 2 * 0.9 + 120
        for at, (number, (hz, millidb)) in enumerate([*BAND.items(), (BESIDE, (HZ, 0))]):
            ffmpeg("-f", "lavfi", "-i", "color=gray:s=320x180:r=5:d=%d" % seconds, "-f", "lavfi", "-i", "aevalsrc='%f*sin(2*PI*%d*t)|%f*sin(2*PI*%d*t)':s=48000:d=%d" % (LEVEL, hz, LEVEL, hz, seconds),
                   "-ac", "2", "-c:v", "libx264", "-preset", "ultrafast", "-pix_fmt", "yuv420p", "-c:a", "pcm_f32le", "%s/tone%d.mov" % (folder, number))
            r, s = json.loads(json.dumps(row)), json.loads(json.dumps(strip))
            r.update(id={"value": number}, name="Tone %d" % number, kind={"Media": {"asset_uri": "asset://clips/tone%d.mov" % number}})
            s.update(input={"value": number}, group=None)
            s["state"].update(follow_video=False, muted=False, gain=millidb)
            s["state"]["sends"]["master"] = True
            s["state"]["sends"]["aux"][at].update(enabled=True, tap="PostFader")
            p["inputs"] = [x for x in p["inputs"] if x["id"]["value"] != number] + [r]
            p["input_audio_strips"] = [x for x in p["input_audio_strips"] if x["input"]["value"] != number] + [s]
        p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}


class GroupDesk(Desk):
    def mute(self, group, on):
        """As Desk.mute, for a group: the same wait for the receipt."""
        say = self.say

        def swapped(kind, body):
            if kind == "Command":
                body["payload"] = {"Mixer": {"operation": {"Group": {"group": group, "change": {"Mute": {"muted": on}}}}}}
            say(kind, body)
        self.say = swapped
        try:
            super().mute(0, on)
        finally:
            self.say = say


def refused(studio, *words, role="ADMIN"):
    try:
        studio.cli(*words, role=role)
    except Failed as why:
        return str(why)
    return ""


def group_line(studio):
    return next((l for l in studio.cli("mixer", "list").splitlines() if l.startswith("group ")), "")


def group_story(held):
    faulthandler.dump_traceback_later(120 + 3 * MUTES, exit=True)
    studio = Band("band", [7], rtc=None, extra=[w for n in range(4) for w in ("--record-track", "T%d=aux:%s" % (n, "ABCD"[n]))] + ["--record-track-codec", "pcm"])
    held.append(studio.stop)
    judge("a new show has no group", group_line(studio) == "", group_line(studio))

    # Making and filling it is an edit of the project; playing it is not.
    said = refused(studio, "mixer", "group", 1, "create", "Band", role="OPERATOR")
    judge("an operator may not make a group", said != "" and group_line(studio) == "", said[-200:])
    said = refused(studio, "mixer", "group", 1, "mute", "on")
    judge("a group that nobody made cannot be muted", "strip group 1" in said, said[-200:])
    studio.cli("mixer", "group", 1, "create", "Band", role="ADMIN")
    for n in BAND:
        studio.cli("mixer", "group", 1, "add", n, role="ADMIN")
    line = group_line(studio)
    judge("it has its name and its three strips", 'name="Band"' in line and "strips=3,5,6" in line, line)
    studio.cli("mixer", "group", 2, "create", "Desk", role="ADMIN")
    said = refused(studio, "mixer", "group", 2, "add", 5)
    judge("a strip in one group cannot join another, and the refusal names the first", "Band" in said and "one group" in said, said[-240:])
    studio.cli("mixer", "group", 2, "delete", role="ADMIN")
    judge("a deleted group is gone", studio.cli("mixer", "list").count("\ngroup ") + studio.cli("mixer", "list").startswith("group ") == 1)

    studio.cli("record", "start", "--wait")
    time.sleep(2)
    dice, desk = random.Random(SEED), GroupDesk(studio)
    for turn in range(MUTES):
        for on in (True, False):
            desk.mute(1, on)
            if turn == MUTES // 2 and on:
                during = [state(studio, n) for n in BAND]
            time.sleep(dice.uniform(0.18, 0.5))
    judge("while the group is muted each strip says so and keeps its own switch", all("mute=off" in l and "group-mute=on" in l for l in during), " | ".join(during))
    took = sorted(desk.took)
    print("  info %d receipts, %.0f ms in the middle, %.0f ms at most" % (len(took), 1000 * took[len(took) // 2], 1000 * took[-1]), flush=True)

    # The fader is added to theirs, which do not move. Undo of an edit leaves it alone.
    own = [state(studio, n).split("gain=")[1].split()[0] for n in BAND]
    studio.cli("mixer", "group", 1, "gain", -6)
    time.sleep(1.5)
    judge("the strips keep their own faders", own == [state(studio, n).split("gain=")[1].split()[0] for n in BAND], own)
    studio.cli("mixer", "group", 1, "remove", 6, role="ADMIN")
    time.sleep(1.5)
    studio.cli("undo", role="ADMIN")
    judge("undo puts a strip back into its group", "strips=3,5,6" in group_line(studio) and "gain=-6" in group_line(studio), group_line(studio))
    time.sleep(1.5)
    studio.cli("record", "stop", "--wait")
    held.remove(studio.stop)
    studio.stop()

    tracks = [samples(whole_film(studio.record), n + 1) for n in range(4)]
    found = []
    for at, (number, (hz, millidb)) in enumerate(BAND.items()):
        # As if every fader stood at 0 dB, up to where the group's own fader moved.
        whole = tracks[at] / GAIN(millidb)
        zeros = ends(whole == 0, 1500)
        x = whole[:zeros[-1][1] + RATE // 10] if zeros else whole
        found.append(exact("strip %d at %g dB" % (number, millidb / 1000), x, hz))
        late = np.abs(whole[len(x) + RATE // 2:])
        level = late[:len(late) // 480 * 480].reshape(-1, 480).max(1) / LEVEL
        low, last = float(level.min()), float(np.median(level[-50:]))
        judge("strip %d ends 6 dB below its own fader" % number, abs(last - GAIN(-6000)) < 2e-3 and abs(low - GAIN(-6000)) < 2e-3, "%.4f, %.4f at the lowest" % (last, low))
        if number == 6:
            judge("out of the group it has its own level again", abs(float(level[level > 0.9].max(initial=0)) - 1) < 2e-3, "%.4f" % level.max())
    if all(len(rows) == MUTES for rows in found):
        # Where the last sample of a fade happens to be a zero of its tone, that track is silent one sample earlier.
        apart = [max(r[k][1] for r in found) - min(r[k][1] for r in found) for k in range(MUTES)]
        back = [max(r[k][2] for r in found) - min(r[k][2] for r in found) for k in range(MUTES)]
        judge("all three reach zero at the same sample, and leave it at the same", max(apart) <= 1 and max(back) <= 1, "%d and %d samples apart at most" % (max(apart), max(back)))
    else:
        judge("all three were silent as often as the group", False, [len(r) for r in found])
    beside = np.abs(tracks[3][RATE // 10:len(tracks[3]) // 480 * 480 - RATE // 10])
    beside = beside[:len(beside) // 480 * 480].reshape(-1, 480).max(1)
    judge("the strip beside the group never changed", abs(beside.min() - LEVEL) < 1e-3 and abs(beside.max() - LEVEL) < 1e-3, "%.4f to %.4f" % (beside.min(), beside.max()))


if __name__ == "__main__":
    held = []
    try:
        group_story(held)
    except Failed as why:
        judge("the story runs to its end", False, str(why)[-1500:])
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as why:
                print("  NOTE while ending: %s" % str(why)[:200], flush=True)
    sys.exit(1 if FAILED else 0)
