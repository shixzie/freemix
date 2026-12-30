"""The run behind overlay_turn.sh.

A white bar comes and goes with a slow wipe over a numbered movie. Where its edge stands in a picture is the step of the wipe, and
the movie's number says how many ticks lie between two pictures. A press lands on whatever step the machine has come to: the judge
does not ask which. It asks that the edge never jumps, and that it turns only where it was told to.

Two more shows: --steps has cues, shortcuts and scripts put the bar on and off on a channel with a wipe, and --mixes has vMix
functions do it in a picture of mix 2, where a channel with a fade fades. There the judge asks which of them cut and which play."""
import json, math, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from schedule_media import H, W
from switcher_kit import WORK, Daemon, check, code, judged, luma, must, new_show, note, png, run

FPS, LENGTH, LONG = 15, 1500, 90                # the wipe takes six seconds
MARK, CARD, CHANNEL = 8, 9, 2
TOP, ROW = 162, 171                             # the bar lies below the movie's digits
STEP = W / LONG                                 # columns in a tick
CLIP = WORK + "/turn.mp4"
SHORT = 30                                      # the transitions of the two other shows take two seconds


def card(p, show="turn"):
    png("%s/%s.freemix/assets/bar.png" % (WORK, show), W, H, lambda x, y: (255, 255, 255, 255) if y >= TOP else (0, 0, 0, 0))
    one, sound = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    one.update(id={"value": CARD}, name="Bar", kind={"Image": {"config": {"asset_uri": "asset://bar.png"}}})
    sound["input"] = {"value": CARD}
    p["inputs"].append(one)
    p["input_audio_strips"].append(sound)


def edge(raw):
    """How many columns of the bar show, or None if the row is not a bar and then the movie."""
    row = [v > 160 for v in raw[ROW * W:(ROW + 1) * W]]
    count = sum(row)
    return count if all(row[:max(0, count - 3)]) and not any(row[count + 3:]) else None


def shade(raw):
    """The same for a bar that fades in: how white the row is, over the grey of the movie."""
    grey = 64 + MARK * 3
    return round((sum(raw[ROW * W:(ROW + 1) * W]) / W - grey) / (235 - grey) * W)


def drawn(d, recorder=1):
    """Pictures drawn for the recorder. A tick that was left out moves neither the movie nor the wipe."""
    row = next(r for r in json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"] if (r["kind"], r["id"]) == ("recorder", recorder))
    return row["accepted"] - row["repeated"]


def settle(d, pictures, recorder=1):
    until, end = drawn(d, recorder) + pictures, time.monotonic() + 120
    while (have := drawn(d, recorder)) < until:
        must("the show goes on", time.monotonic() < end, "%d pictures short after 120 s" % (until - have))
        time.sleep(0.05)


def walk(shots):
    """`shots`: (number of the movie's picture, columns of the bar). (what is wrong, pictures missing or late, where the edge turned
    or came to rest, as steps)"""
    wrong, off, turns, way, still, last = [], 0, [], 0, 0, None
    for i, (number, have) in enumerate(shots):
        if number is None or have is None:
            wrong.append("picture %d shows no %s" % (i, "number" if number is None else "bar"))
            continue
        if last is None:
            last = (number, have)
            turns.append(have)
            continue
        by, moved = number - last[0], have - last[1]
        if by < 0:
            wrong.append("picture %d goes back from number %d to %d" % (i, last[0], number))
        far = (abs(moved) - by * STEP - 3) / STEP
        if far > 5:
            wrong.append("picture %d: the edge jumps from column %d to %d in %d tick(s)" % (i, last[1], have, by))
        elif far > 0:
            off += math.ceil(far)               # the movie waited, or a picture is not there
        off += max(0, by - 1)
        now = 0 if abs(moved) < 2 else 1 if moved > 0 else -1
        still = still + by if now == 0 else 0
        if still > 3 and 6 < have < W - 6:
            wrong.append("picture %d: the edge stands still at column %d" % (i, have))
            still = 0
        if now and now != way:
            if way:
                turns.append(last[1])
            way = now
        last = (number, have)
    return wrong, off, [round(t / STEP) for t in turns + ([last[1]] if last else [])]


def judge(shots, late):
    wrong, off, turns = walk(shots)
    for line in wrong[:6]:
        note("WRONG " + line)
    judged("the edge of the bar never jumps and never stands still on its way", wrong, off, off <= late, "%d pictures; it turned or ended at the steps %s of %d" % (len(shots), turns, LONG))
    middle = lambda step: 6 <= step <= LONG - 6
    cuts = "; it cuts, so there is no wipe to press into" if any("in 1 tick" in line and "from column 0 to %d " % W in line for line in wrong) else ""
    good = not cuts and len(turns) == 7 and all(abs(turns[k] - want) <= 2 for k, want in ((0, 0), (1, LONG), (3, LONG), (4, 0), (6, 0)))
    pressed = good and middle(turns[2]) and middle(turns[5])
    check("it comes, goes, is called back on its way, goes, comes and is put off on its way", pressed,
          "%s%s" % (turns, cuts or ("; a press came after the end of the wipe, so nothing is known of it" if good and not pressed else "")))


def record(d, recorder=1):
    d.post("/api/record/start", recorder=recorder)
    end = time.monotonic() + 40
    while not any((r["kind"], r["id"], r["state"]) == ("recorder", recorder, "recording") for r in json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"]):
        must("the recorder runs", time.monotonic() < end, d.tail())
        time.sleep(0.1)
    settle(d, FPS, recorder)


def moves(shots):
    """What is wrong, and how the bar came and went: (1 whole or 0 gone, ticks since it was last at rest, pictures on its way)."""
    wrong, out, on_way, at, last = [], [], 0, None, None
    for i, (number, have) in enumerate(shots):
        if number is None or have is None:
            wrong.append("picture %d shows no %s" % (i, "number" if number is None else "bar"))
            continue
        rest = 1 if have > W - 7 else 0 if have < 7 else None
        if rest is None:
            on_way += 1
            continue
        if at is not None and rest != at:
            out.append((rest, number - last, on_way))
        elif on_way:
            wrong.append("picture %d: the bar turned round on its way" % i)
        at, last, on_way = rest, number, 0
    return wrong + (["the bar is still on its way at the end"] if on_way else []), out


def faults_of(shots, presses):
    """`presses`: (name, comes, plays) in the order in which they were made. (what is wrong, pictures missing or late, the moves)"""
    wrong, seen = moves(shots)
    off = 0
    if len(seen) != len(presses):
        wrong.append("the bar came and went %d times, and %d presses were made" % (len(seen), len(presses)))
    for (name, comes, plays), (rest, ticks, on_way) in zip(presses, seen):
        if rest != comes:
            wrong.append("%s: the bar %s" % (name, "came" if rest else "went"))
        elif plays and on_way < SHORT // 3:
            wrong.append("%s: it cut" % name)
        elif not plays and on_way:
            wrong.append("%s: it did not cut, %d pictures on its way" % (name, on_way))
        else:
            off += max(0, abs(ticks - (SHORT if plays else 1)) - (3 if plays else 0))
    return wrong, off, seen


def judge_moves(what, shots, presses, late):
    wrong, off, seen = faults_of(shots, presses)
    for line in wrong[:6]:
        note("WRONG " + line)
    judged(what, wrong, off, off <= late, "%d pictures; %s" % (len(shots), seen))


def play(d, clip, read, presses, recorder=1):
    """Makes each press and waits until the bar is at rest. The shots of the recording."""
    record(d, recorder)
    for name, _, _, press in presses:
        press()
        settle(d, SHORT + 10, recorder)
    must("the orders are done before the movie ends", drawn(d, recorder) < LENGTH - FPS, drawn(d, recorder))
    d.stop()
    left_out = d.holes()
    note("the daemon's own counts: left out %s; late %s; movies without a picture %s; orders asked again %s" % (left_out, d.late, d.starved or "none", d.again or "none"))
    shots = []
    for raw in luma(clip):
        seen = code(raw)
        shots.append((seen[1] if seen and seen[0] == MARK else None, read(raw)))
    return shots, d.late.get("recorder %d" % recorder, 0) + d.starved.get(1, 0)


def channels(p):
    p["overlay_channels"] = [{"channel": CHANNEL, "transition": "Wipe", "duration_frames": SHORT}, {"channel": CHANNEL + 1, "transition": "Fade", "duration_frames": SHORT}]


def steps():
    """Cues 1 and 2 are written as projects held them before a step could say that it cuts: without the word."""
    clip, bar = WORK + "/steps.mp4", {"Fixed": {"input": {"value": CARD}}}

    def edit(p):
        card(p, "steps")
        channels(p)
        on, off = {"channel": CHANNEL, "input": bar}, {"channel": CHANNEL}
        rows = [("Old on", {"Overlay": on}), ("Old off", {"OverlayOff": off}), ("On", {"Overlay": dict(on, cut=False)}), ("Off, cut", {"OverlayOff": dict(off, cut=True)})]
        p["cue_lists"] = [{"id": 1, "name": "Show", "cues": [{"id": n + 1, "name": name, "actions": [step]} for n, (name, step) in enumerate(rows)]}]
        # A number in a script is the place in the list of inputs, not the ID, so the bar goes by its name.
        lines = ['overlay %d, "Bar"' % CHANNEL, "overlay_off_cut %d" % CHANNEL, 'overlay_cut %d, "Bar"' % CHANNEL, "overlay_off %d" % CHANNEL]
        p["scripts"] = [{"id": n + 1, "name": "Script %d" % (n + 1), "source": line + "\n"} for n, line in enumerate(lines)]

    d = Daemon(new_show("steps", FPS, [(1, "Movie", MARK, LENGTH, 0), (2, "Other", 14, 60, 0)], 1, 2, edit), "--record-program", clip)
    d.remote("shortcut", "add", "1", "On", "do", "overlay:%d:%d" % (CHANNEL, CARD))
    d.remote("shortcut", "add", "2", "Off", "do", "overlay-off:%d:cut" % CHANNEL)
    check("the list of shortcuts names the one that cuts, and only it", [" cuts" in row for row in d.remote("shortcut", "list").splitlines() if row.strip().startswith("shortcut ")] == [False, True], d.remote("shortcut", "list"))
    cue = lambda n: lambda: d.remote("cue", "go", "1", str(n), key="operator")
    key = lambda n: lambda: d.remote("shortcut", "run", str(n), key="operator")
    script = lambda n: lambda: d.remote("script", "run", str(n))
    presses = [("a saved cue step without the word, on", 1, False, cue(1)), ("a saved cue step without the word, off", 0, True, cue(2)),
               ("a new cue step, on", 1, True, cue(3)), ("a cue step that is set to cut, off", 0, False, cue(4)),
               ("a shortcut, on", 1, True, key(1)), ("a shortcut that is set to cut, off", 0, False, key(2)),
               ("a script's overlay", 1, True, script(1)), ("a script's overlay_off_cut", 0, False, script(2)),
               ("a script's overlay_cut", 1, False, script(3)), ("a script's overlay_off", 0, True, script(4))]
    shots, late = play(d, clip, edge, presses)
    judge_moves("cues, shortcuts and scripts play the channel's wipe, and cut where they say so or are from before the word", shots, [p[:3] for p in presses], late)


def mixes():
    clip = WORK + "/mix2.mp4"

    def edit(p):
        card(p, "mixes")
        channels(p)
        p["secondary_mixes"] = [{"number": 2, "name": "Mix 2", "mode": "PreviewProgram", "program": {"Input": {"input": {"value": 1}}}, "preview": {"Input": {"input": {"value": 2}}}}]
        p["logical_outputs"].append({"slot": 2, "output": {"value": 2}, "source": {"Mix": {"number": 2}}, "overlays": "All", "audio": "Master"})

    d = Daemon(new_show("mixes", FPS, [(1, "Movie", MARK, LENGTH, 0), (2, "Other", 14, 60, 0)], 1, 2, edit),
               "--record-program", WORK + "/main.mp4", "--record-program-2", clip, "--record-output-2", "2")
    # vMix counts its mixes from 0.
    fade = lambda act, **more: lambda: d.function("OverlayInput%d%s" % (CHANNEL + 1, act), Mix=1, **more)
    wipe = lambda act, **more: lambda: d.function("OverlayInput%d%s" % (CHANNEL, act), Mix=1, **more)
    presses = [("In on a channel that fades", 1, True, fade("In", Input="Bar")), ("Out", 0, True, fade("Out")), ("In again", 1, True, fade("In", Input="Bar")), ("Off", 0, False, fade("Off")),
               ("In on a channel with a wipe", 1, False, wipe("In", Input="Bar")), ("Out there", 0, False, wipe("Out"))]
    shots, late = play(d, clip, shade, presses, 2)
    judge_moves("on mix 2 a vMix overlay fades over the channel's length, Off cuts, and so does a channel with a wipe", shots, [p[:3] for p in presses], late)


def main():
    bundle = new_show("turn", FPS, [(1, "Movie", MARK, LENGTH, 0), (2, "Other", 14, 60, 0)], 1, 2, card)
    d = Daemon(bundle, "--record-program", CLIP)
    d.order("overlayDesk.setTransition", channel=CHANNEL, transition="wipe", frames=LONG)
    record(d)
    name, third = "OverlayInput%d" % CHANNEL, LONG // 3
    d.post("/api/overlays", channel=CHANNEL, source=CARD, active=True)
    settle(d, LONG + 8)
    d.function(name + "Out")
    settle(d, third)
    d.function(name + "In", Input="Bar")        # called back
    settle(d, LONG + 8)
    d.post("/api/overlays", channel=CHANNEL, active=False)
    settle(d, LONG + 8)
    d.function(name + "In", Input="Bar")
    settle(d, third)
    d.post("/api/overlays", channel=CHANNEL, active=False)
    settle(d, LONG + 8)
    must("the orders are done before the movie ends", drawn(d) < LENGTH - FPS, drawn(d))
    d.stop()
    left_out = d.holes()
    note("the daemon's own counts: left out %s; late %s; movies without a picture %s; orders asked again %s" % (left_out, d.late, d.starved or "none", d.again or "none"))
    shots = []
    for raw in luma(whole_film(CLIP)):
        seen = code(raw)
        shots.append((seen[1] if seen and seen[0] == MARK else None, edge(raw)))
    judge(shots, d.late.get("recorder 1", 0) + d.starved.get(1, 0))


def self_test():
    """Recordings made up here: a good one passes, and each fault is refused."""
    def film(steps, start=20):
        return [(start + i, W * k // LONG) for i, k in enumerate(steps)]
    up, down, rest = (lambda a, b: list(range(a, b + 1))), (lambda a, b: list(range(a, b - 1, -1))), lambda k: [k] * 9
    way = lambda back, away: rest(0) + up(0, LONG) + rest(LONG) + down(LONG, back) + away + rest(LONG) + down(LONG, 0) + rest(0) + up(0, 31)
    good = film(way(58, up(59, LONG)) + down(30, 0) + rest(0))
    wrong, off, turns = walk(good)
    must("self-test: a good run is accepted", (wrong, off, turns) == ([], 0, [0, LONG, 58, LONG, 0, 31, 0]), (wrong[:3], off, turns))
    faults = {"a wipe that begins anew when it is called back": film(way(58, up(0, LONG)) + down(30, 0) + rest(0)), "one that is whole at once": film(way(58, []) + down(30, 0) + rest(0)),
              "one that goes off from the whole": film(way(58, up(59, LONG)) + down(LONG, 0) + rest(0)), "one that waits in the middle": film(way(58, [58] * 6 + up(59, LONG)) + down(30, 0) + rest(0))}
    for what, shots in faults.items():
        must("self-test: %s is refused" % what, walk(shots)[0], walk(shots))
    gone = good[:140] + good[142:]
    must("self-test: two missing pictures are counted, and are no fault of the wipe", walk(gone)[:2] == ([], 2), walk(gone))
    must("self-test: a picture without a number is refused", walk([(None, 0)] + good)[0])
    bar = lambda k: b"\x10" * (ROW * W) + b"\xeb" * k + b"\x58" * (W - k)
    must("self-test: the edge is found", [edge(bar(k)) for k in (0, 1, 160, W)] == [0, 1, 160, W])
    must("self-test: a bar with a hole is none", edge(b"\x10" * (ROW * W) + b"\xeb" * 50 + b"\x58" * 50 + b"\xeb" * 50 + b"\x58" * (W - 150)) is None)
    must("self-test: a white row is whole, and the movie's own grey is nothing", [shade(b"\x10" * (ROW * W) + bytes([v]) * (2 * W)) for v in (88, 235)] == [0, W])
    column = lambda k, long: (0, W)[k >= long] if long == 1 else W * k // long
    def presses(*rows):
        """The recording of (comes, ticks) at one press every 45 ticks."""
        out = []
        for i, (comes, long) in enumerate(rows):
            out += [(i * 45 + k, column(min(k, long), long) if comes else W - column(min(k, long), long)) for k in range(45)]
        return out
    want = [("on", 1, True), ("off", 0, False), ("on", 1, False), ("off", 0, True)]
    good = presses((1, SHORT), (0, 1), (1, 1), (0, SHORT))
    must("self-test: the presses are told apart", moves(good) == ([], [(1, SHORT, SHORT - 1), (0, 1, 0), (1, 1, 0), (0, SHORT, SHORT - 1)]), moves(good))
    must("self-test: what was asked for is accepted", faults_of(good, want)[:2] == ([], 0), faults_of(good, want))
    for what, film in {"a cut in place of a wipe": presses((1, 1), (0, 1), (1, 1), (0, SHORT)), "a wipe in place of a cut": presses((1, SHORT), (0, SHORT), (1, 1), (0, SHORT)),
                       "a press that did nothing": presses((1, SHORT), (0, 1), (1, 1))}.items():
        must("self-test: %s is refused" % what, faults_of(film, want)[0])
    print("PASS self-test of overlay_turn", flush=True)


if __name__ == "__main__":
    run(*{"--self-test": ("the self-test", self_test), "--steps": ("overlay_turn, steps", steps), "--mixes": ("overlay_turn, mixes", mixes)}.get("".join(sys.argv[1:]), ("overlay_turn", main)))
