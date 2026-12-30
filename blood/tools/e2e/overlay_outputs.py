"""The run behind overlay_outputs.sh.

Below every overlay runs a numbered movie, so each recorded picture says which background and which moment it is. Each channel has
a place of its own in the picture, and its first source and its queued one have greys of their own.

  slot  output shows         overlays                      sound                  kept by
  1     Program              all                           Master                 recorder 1
  2     input 2              routed: 2, 5, 7, 8, then 3    follows the picture    recorder 2
  3     mix 2 (input 3)      channels 1 and 3              follows the picture    stream over RTMP
  4     output 1, Program,   none of its own               bus 2, 12 dB lower     stream over RTMP
        output 2, mix 2

output_routes.sh holds four outputs to one another frame by frame for as long as wanted, with one overlay that never changes.
Here the overlays change all the while, and the question is which of them an output may show."""
import array, collections, functools, json, math, operator, statistics, subprocess, sys, threading, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import stream_lab as lab
from schedule_media import H, W, picture
from switcher_kit import WORK, Daemon, check, code, judged, luma, must, new_show, note, png, run

FPS, LENGTH, LONG = 15, 3000, 7                 # an overlay's transition takes LONG show frames
# input: (mark, tone in Hz). 4 is the movie in overlay channel 8, 5 the second input that Program cuts to.
MOVIES = {1: (8, 400), 2: (14, 700), 3: (20, 1100), 4: (32, 1700), 5: (26, 2600)}
GREY = {mark: 64 + 3 * mark for mark, _ in MOVIES.values()}
CHANNELS = range(1, 9)
DOOR = {2: "vMix", 3: "HTTP", 5: "HTTP", 6: "vMix"}   # who takes these channels and puts them off; the others an agent
EFFECT = {1: "cut", 2: "fade", 3: "merge", 4: "slide", 5: "zoom", 6: "wipe", 7: "fade", 8: "vertical_wipe"}
FIRST = {n: 20 + n for n in range(1, 7)} | {7: 11, 8: 4}
QUEUED = {n: 30 + n for n in range(1, 7)} | {7: 12, 8: 38}
MIX_KEYS = {1: 41, 2: 42}                       # what mix 2 has on its own channels 1 and 2; its output carries 1 and 3
ACCENTS = [250, 60, 225, 85, 200, 110, 175]
SECOND = 140                                    # accent of the queued title
CLIPS = {1: WORK + "/program.mp4", 2: WORK + "/input.mp4"}


def shade(card):
    """The brightness of a card, 0 to 255 in the file."""
    return {38: 10, 41: 255, 42: 0}.get(card, 160 + 10 * (card - 20) if card < 30 else 8 + 10 * (card - 30))


def coded(grey):
    return 16 + grey * 219 / 255


CODED = bytes(round(coded(v)) for v in range(256))


def place(n):
    """Where the card of channel n lies: left, top, right, bottom."""
    left, top = 6 + 104 * ((n - 1) % 3), 24 + 40 * ((n - 1) // 3)
    return left, top, left + 96, top + 34


def cards(p):
    """Every card fills the canvas and is clear but for its place, so that a channel shows only there."""
    row, strip = json.dumps(p["inputs"][0]), json.dumps(p["input_audio_strips"][0])
    folder = WORK + "/outputs.freemix/assets"
    for card, n in [(FIRST[n], n) for n in range(1, 7)] + [(QUEUED[n], n) for n in range(1, 7)] + [(38, 0), (41, 1), (42, 2)]:
        grey, (left, top, right, bottom) = shade(card), place(n) if n else (0, 0, W, H)
        png("%s/c%d.png" % (folder, card), W, H, lambda x, y: (grey, grey, grey, 255) if left <= x < right and top <= y < bottom else (0, 0, 0, 0))
        one, sound = json.loads(row), json.loads(strip)
        one.update(id={"value": card}, name="Card %d" % card, kind={"Image": {"config": {"asset_uri": "asset://c%d.png" % card}}})
        sound["input"] = {"value": card}
        p["inputs"].append(one)
        p["input_audio_strips"].append(sound)


RATES = []                                      # (pictures in recorder 1, a grid is drawn on one tick in so many, times that this fell)


def drawn(d):
    """Pictures that the show has drawn for recorder 1. A tick that a loaded computer had no time for is a repeat of the last
    picture without sound. No order acts in it and the movies wait, so it does not count as time that has passed."""
    now = json.loads(d.http("GET", "/api/media/status", key="viewer")[1])
    row = next(r for r in now["destinations"] if (r["kind"], r["id"]) == ("recorder", 1))
    less = now.get("shedding") or {"multiview_every": 1, "taken": 0}
    RATES.append((row["accepted"], less["multiview_every"], less["taken"]))
    return row["accepted"] - row["repeated"]


class Titles(threading.Thread):
    """Changes the text and the accent of the title on air, one edit after the other, while the operator plays overlays."""

    def __init__(self, d):
        super().__init__(daemon=True)
        self.d, self.sent, self.on, self.why = d, [], True, None

    def change(self, live=True):
        n = len(self.sent)
        now = self.d.agent("titles.get", title="11")
        self.d.order("titles.setFields", title="11", titleRevision=now["titleRevision"], onAir=live, fields=[
            {"field": "1", "text": "%s %d" % ("MWMWMW" if n % 2 else "iii", n % 10)}, {"field": "3", "color": dict.fromkeys(("red", "green", "blue"), ACCENTS[n % len(ACCENTS)]) | {"alpha": 255}}])
        self.sent.append(ACCENTS[n % len(ACCENTS)])

    def run(self):
        try:
            while self.on:
                self.change()
                until = drawn(self.d) + 6
                while self.on and drawn(self.d) < until:
                    time.sleep(0.1)
        except Exception as why:
            self.why = why

    def end(self):
        self.on = False
        self.join(120)
        check("the title on air was changed all the while", self.why is None and not self.is_alive() and len(self.sent) > 8, self.why or "%d edits" % len(self.sent))


class Show:
    def __init__(self, d):
        self.d = d
        self.generation = {r["input"]: r["generation"] for r in d.agent("overlayDesk.sources")["inputs"]}
        # What each output must show after each order: (order, background, one letter a channel, the channel that plays its
        # transition or 0 where all is done in one picture).
        # Letters: - nothing, a the first source, q the queued one, m the mix's own key.
        self.base = {1: 1, 2: 2, 3: 3}
        self.state = {1: ["-"] * 8, 2: ["-"] * 8, 3: ["-"] * 8}
        self.routed = {2, 5, 7, 8}
        self.main = ["-"] * 8
        self.plan = {n: [("the start", MOVIES[self.base[n]][0], "-" * 8, 0)] for n in self.base}

    def note(self, what, plays=0):
        self.state[1] = list(self.main)
        self.state[2] = [self.main[n - 1] if n in self.routed else "-" for n in CHANNELS]
        for n, rows in self.plan.items():
            now = (MOVIES[self.base[n]][0], "".join(self.state[n]))
            if now != rows[-1][1:3]:
                rows.append((what, *now, plays if plays and EFFECT[plays] != "cut" else 0))

    def settle(self, pictures):
        until, end = drawn(self.d) + pictures, time.monotonic() + 90
        while drawn(self.d) < until:
            must("the show goes on", time.monotonic() < end, "%d of %d pictures after 90 s" % (pictures - until + drawn(self.d), pictures))
            time.sleep(0.05)

    def takes(self, n):
        return 0 if EFFECT[n] == "cut" else LONG

    def take(self, n):
        # Whoever asks, the channel plays the transition that it is set up with.
        if DOOR.get(n) == "vMix":
            self.d.function("OverlayInput%dIn" % n, Input="Card %d" % FIRST[n])
        elif DOOR.get(n) == "HTTP":
            self.d.post("/api/overlays", channel=n, source=FIRST[n], active=True)
        else:
            self.d.order("overlayDesk.take", "switch", channel=n, input=str(FIRST[n]), generation=self.generation[str(FIRST[n])])
        self.main[n - 1] = "a"

    def off(self, n):
        if DOOR.get(n) == "vMix":
            self.d.function("OverlayInput%dOut" % n)
        elif DOOR.get(n) == "HTTP":
            self.d.post("/api/overlays", channel=n, active=False)
        else:
            self.d.order("overlayDesk.off", "switch", channel=n)
        self.main[n - 1] = "-"

    def play(self, titles):
        d = self.d
        self.settle(FPS)
        for n in (7, 1, 2, 3, 4, 5, 6, 8):
            self.take(n)
            self.note("take %d" % n, n)
            self.settle(LONG + 4)
            if n == 7:
                titles.start()
        air = {r["channel"]: (r["source"] and r["source"]["input"], r["queued"]) for r in d.agent("overlayDesk.channels")["channels"]}
        check("eight channels are on air at once, each with its own source and a queue", air == {n: (str(FIRST[n]), 1) for n in CHANNELS}, air)
        # Program cuts to the input on Preview under all eight.
        d.post("/api/switch/cut")
        self.base[1] = 5
        self.note("Program cuts to input 5")
        self.settle(2 * FPS)
        # The outputs of a channel are changed while it is on air.
        d.order("overlayDesk.setOutput", "edit,switch", channel=3, output="2", included=True)
        self.routed.add(3)
        self.note("output 2 gets channel 3")
        self.settle(4)
        d.order("overlayDesk.setOutput", "edit,switch", channel=5, output="2", included=False)
        self.routed.remove(5)
        self.note("output 2 loses channel 5")
        self.settle(4)
        # Mix 2 has keys of its own. Its output carries channels 1 and 3, so the key on 2 stays away from it.
        for n, card in MIX_KEYS.items():
            d.order("mixes.setOverlay", "switch", mix=2, channel=n, source=str(card), frames=0)
            if n == 1:
                self.state[3][0] = "m"
            self.note("mix 2 gets a key on %d" % n)
            self.settle(4)
        for n in (1, 2, 3, 4, 5, 6, 8, 7):
            if n == 7:
                titles.end()
            d.order("overlayDesk.next", "switch", channel=n, input=str(QUEUED[n]))
            self.main[n - 1] = "q"
            self.note("next of %d" % n, n)
            self.settle(LONG + 4)
        for n in CHANNELS:
            self.off(n)
            self.note("off %d" % n, n)
            self.settle(LONG + 4)


# ------------------------------------------------------------------ the judge

@functools.lru_cache(maxsize=64)
def background(mark, number):
    return picture(mark, number).translate(CODED)


def spots(box, inset, across, down):
    left, top, right, bottom = box
    return [(x, y) for y in range(top + inset, bottom - inset, down) for x in range(left + inset, right - inset, across)]


# Close enough together that no other kind or length passes for the one that a channel is set to: the self-test tries them all.
SPOTS = {n: spots(place(n), 5, 6, 8) for n in range(1, 7)} | {7: spots((118, 160, 176, 163), 0, 6, 1), 8: spots((273, 130, 310, 166), 0, 12, 1)}   # not on the movie's digits, which reach to 268 from picture 1000 on
WANT = {n: {"a": coded(shade(FIRST[n])), "q": coded(shade(QUEUED[n]))} for n in range(1, 7)} | {7: {"a": 40, "q": 40}, 8: {"a": coded(GREY[32]), "q": coded(shade(38))}}

# One recorded picture: the input below and its picture's number, one letter a channel, and the brightness at the spots of each
# channel. A letter is '?' where the channel is neither away nor whole.
Shot = collections.namedtuple("Shot", "mark number letters have")


def below(mark, number, n):
    whole = background(mark, number)
    return [whole[y * W + x] for x, y in SPOTS[n]]


def look(raw, left=0, top=0, half=1):
    seen = code(raw, left, top, half)
    if seen is None or seen[0] not in GREY:
        return Shot(None, None, "?", {})
    letters, all_have = "", {}
    for n in CHANNELS:
        have, under = [raw[(top + y // half) * W + left + x // half] for x, y in SPOTS[n]], below(*seen, n)
        like = lambda wanted: sum(abs(h - w) < 6 for h, w in zip(have, wanted)) >= 0.93 * len(have)
        found = "-" if like(under) else next((k for k, v in WANT[n].items() if like([v] * len(have))), "?")
        if found == "?" and n in MIX_KEYS and like([coded(shade(MIX_KEYS[n]))] * len(have)):
            found = "m"
        letters += found
        all_have[n] = have
    if letters[6] == "a" and half == 1:
        # Two titles have the same box. The accent tells them apart where it is fixed.
        letters = letters[:6] + ("q" if abs(accent(raw) - coded(SECOND)) < 5 else "a") + letters[7:]
    return Shot(*seen, letters, all_have if half == 1 else {})


def accent(raw):
    return statistics.median(raw[y * W + x] for y in range(140, 160, 2) for x in (16, 17))


BOX = (209, 115, 315, 175)                      # where channel 8 lies, scaled down


def inside(n, x, y):
    """Whether a point of the canvas belongs to the source of channel n where it lies at rest. None in the left half of channel 8:
    there it does, but its white border and the movie's digits have a brightness of their own."""
    left, top, right, bottom = place(n) if n < 7 else BOX
    if not (left <= x < right and top <= y < bottom):
        return False
    return None if n == 8 and x < 270 else True


def share(kind, n, step, long, enters, x, y):
    """How much of channel n's source a point shows at a step of its transition, 0 to 1."""
    k = step if enters else long - step
    lies = inside
    if n == 8 and kind != "merge":
        # A wipe masks the overlay's own picture, and slide and zoom go by its own size: all three happen in the box it is scaled
        # into. A merge puts together two whole canvases.
        left, top, right, bottom = BOX
        x, y = (x - left) * W / (right - left), (y - top) * H / (bottom - top)
        lies = lambda n, u, v: inside(n, left + u * (right - left) / W, top + v * (bottom - top) / H)
    if kind == "fade":
        return k / long if lies(n, x, y) else 0
    if kind == "wipe":
        return x < W * k // long and lies(n, x, y)
    if kind == "vertical_wipe":
        return y < H * k // long and lies(n, x, y)
    if kind == "slide":
        return lies(n, x + W - W * k // long, y)
    if kind == "zoom":
        wide, high = W * k // long, H * k // long
        return wide > 0 and high > 0 and lies(n, (x - (W - wide) / 2) * W / wide, (y - (H - high) / 2) * H / high)
    # Merge: the two halves of the new picture come in from both sides over the old one. Here one of the two is empty.
    half = W // 2 * step // long
    if not enters:
        return half <= x < W - half and inside(n, x, y)
    return inside(n, x + W // 2 - half if x < half else x - W // 2 + half, y) if x < half or x >= W - half else False


@functools.lru_cache(maxsize=None)
def shares(kind, n, step, long, enters):
    """`share` for each spot of the channel; None where an edge passes closer than two pixels, as an encoder softens edges."""
    out = []
    for x, y in SPOTS[n]:
        near = {share(kind, n, step, long, enters, x + dx, y + dy) for dx in (-2, 0, 2) for dy in (-2, 0, 2)}
        out.append(near.pop() if len(near) == 1 else None)
    return out


def title_moves(step, enters):
    """How much of itself a title shows by its own animation: a lower third comes in 400 ms and goes in 300 ms, both on a cubic curve
    (pkgs/titles, TitlePreset.LowerThird)."""
    gone = min(1, step * 1000 / FPS / (400 if enters else 300))
    return 1 - (1 - gone if enters else gone) ** 3


def fits(shot, n, letter, kind, step, long, enters):
    """Whether channel n stands in the picture as its transition has it at this step."""
    have, under, card = shot.have[n], below(shot.mark, shot.number, n), WANT[n][letter]
    if n == 7:
        # The title has a move of its own, which goes on top of the fade.
        shown = statistics.median((h - u) / (card - u) for h, u in zip(have, under))
        k = (step if enters else long - step) / long
        return kind == "fade" and abs(shown - k * title_moves(step, enters)) < 0.04
    pairs = [(h, u + (card - u) * s) for h, u, s in zip(have, under, shares(kind, n, step, long, enters)) if s is not None]
    # A step on which no spot can be judged would let everything pass.
    return len(pairs) >= 4 and sum(abs(h - w) < 6 for h, w in pairs) >= 0.97 * len(pairs)


def fresh(shots):
    """[(place in the file, shot, tick)] without the pictures that repeat the one before, what is wrong with the numbers, and how
    many pictures are missing or twice, with where. A movie goes on by one picture a tick, so its numbers are the clock: a jump is
    of ticks that are not in the file. If the movie waits and what stands on it goes on, a tick has passed all the same."""
    out, wrong, off, where, tick = [], [], 0, [], 0
    for i, shot in enumerate(shots):
        if shot.mark is None:
            wrong.append("picture %d shows no input" % i)
            continue
        old = out[-1][1] if out else None
        if old and shot[:2] == old[:2]:
            if shot.letters == old.letters and all(abs(a - b) < 6 for n in shot.have if n != 7 for a, b in zip(shot.have[n], old.have[n])):
                continue
            off += 1
            where.append("picture %d repeats number %d of input mark %d, but with %s after %s" % (i, shot.number, shot.mark, shot.letters, old.letters))
        by = shot.number - old.number if old and shot.mark == old.mark else 1
        if by < 0:
            wrong.append("picture %d goes back from number %d to %d of input mark %d" % (i, old.number, shot.number, shot.mark))
        elif by > 1:
            off += by - 1
            where.append("picture %d jumps from number %d to %d of input mark %d" % (i, old.number, shot.number, shot.mark))
        tick += max(1, by)
        out.append((i, shot, tick))
    return out, wrong, off, where


def named(run, n, letter, enters):
    """Which transition of the kinds used here the pictures of `run` do show, for the message."""
    for kind in sorted({k for k in EFFECT.values() if k != "cut"}):
        for long in range(2, 41):
            for first in range(1, 4):
                if len(run) >= long - 1 and all(fits(s, n, letter, kind, k, long, enters) for k, (_, s, _) in enumerate(run[first - 1:first + long - 2], 1)):
                    return "it is a %s of %d" % (kind, long)
    return "it is none of the kinds in use"


def walk(name, plan, shots, explain=named):
    """Holds every picture of an output to its plan, the first and the last included: a state stands still, and between two of them
    stand exactly the pictures of the one transition that was ordered, each at its step. What is wrong, the transitions that were
    held to their kind and length, {place in the file: channel that moves there}, and what `fresh` says is missing or twice. Such a
    picture is no excuse for the others: each still has to be the one of its tick."""
    seen, wrong, off, where = fresh(shots)
    if not seen or (seen[0][1].mark, seen[0][1].letters) != plan[0][1:3]:
        return wrong + ["%s does not begin with %s: %s" % (name, plan[0][1:3], seen and seen[0][1][:3])], [], {}, off, where
    rest = lambda row, i: i < len(seen) and (seen[i][1].mark, seen[i][1].letters) == row[1:3]
    at, played, moving = 0, [], {}
    for old, new in zip(plan, plan[1:]):
        while rest(old, at):
            at += 1
        if at == len(seen):
            wrong.append("%s never comes to `%s`" % (name, new[0]))
            break
        n, still = new[3], lambda letters: letters[:new[3] - 1] + letters[new[3]:]
        if n:
            # The first steps of a wipe may look as before and its last as after. So the step 0 is looked for.
            letter, enters = (new[2][n - 1], True) if new[2][n - 1] != "-" else (old[2][n - 1], False)
            alone = lambda s: s.mark == new[1] and still(s.letters) == still(new[2])
            for zero in range(seen[at][2] - 1, seen[at - 1][2] - LONG, -1):
                steps = [i for i in range(max(0, at - LONG), min(len(seen), at + LONG)) if zero < seen[i][2] < zero + LONG]
                end = steps[-1] + 1 if steps else at
                if rest(new, end) and all(alone(seen[i][1]) and fits(seen[i][1], n, letter, EFFECT[n], seen[i][2] - zero, LONG, enters) for i in steps) and 2 * len(steps) >= LONG:
                    break
            else:
                way = seen[at:next((i for i in range(at, len(seen)) if rest(new, i)), at + 2 * LONG)]
                odd = next(("; %s is another channel's or input's" % (s[:3],) for _, s, _ in way if not alone(s)), "")
                wrong.append("%s at `%s`, picture %d: not a %s of %d pictures, %s%s: %s" % (name, new[0], seen[at][0], EFFECT[n], LONG,
                    "%d pictures lie between the two states" % len(way), odd or "; " + explain(seen[at - 1:at + 60], n, letter, enters), " ".join(s.letters for _, s, _ in way[:14])))
                break
            moving |= {seen[i][0]: n for i in steps}
            played.append(new[0])
            at = end
        elif not rest(new, at):
            wrong.append("%s at `%s`, picture %d: %s follows %s, not %s" % (name, new[0], seen[at][0], seen[at][1][:3], old[1:3], new[1:3]))
            break
    else:
        odd = next((s for i, (_, s, _) in enumerate(seen) if i >= at and not rest(plan[-1], i)), None)
        if odd:
            wrong.append("%s shows %s after the last order" % (name, odd[:3]))
    return wrong, played, moving, off, where


TICK = 48000 // FPS                             # samples
HANN = [(1 - math.cos(2 * math.pi * i / TICK)) / TICK * 2 for i in range(TICK)]
WAVES = {f: [[wave(2 * math.pi * f * i / 48000) for i in range(TICK)] for wave in (math.sin, math.cos)] for _, f in MOVIES.values()}


def decibel(v):
    return 20 * math.log10(max(v, 1e-6))


def sound(path):
    """The sound of a recording, from the first picture on."""
    said = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=codec_type,start_time", "-of", "json", path], capture_output=True).stdout
    start = {s["codec_type"]: float(s["start_time"]) for s in json.loads(said)["streams"] if s["codec_type"] in ("audio", "video")}
    raw = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:a:0", "-ac", "1", "-ar", "48000", "-f", "f32le", "-"], capture_output=True).stdout
    out = array.array("f")
    out.frombytes(raw[:len(raw) // 4 * 4])
    return out[max(0, round((start["video"] - start["audio"]) * 48000)):]


def tones(samples, count, holes, wanted, level):
    """Judges every one of `count` ticks. `holes` are the ticks for which the show mixed nothing, as their picture is a repeat; an
    encoder spreads such an edge into the tick beside it, which must have sound and is not measured. (ticks measured, ticks beside
    a hole, what is wrong, the loudest other tone)"""
    measured, beside, wrong, other = 0, 0, [], -120
    # The last tick may be cut off by the end of the file, and the first has the encoder's beginning.
    for i in range(1, min(count, len(samples) // TICK) - 1):
        if i in holes:
            continue
        part = samples[i * TICK:(i + 1) * TICK]
        near = i - 1 in holes or i + 1 in holes
        loud = [max(map(abs, part[k:k + 320])) > 0.004 for k in range(0, TICK, 320)]
        if near:
            beside += 1
            if sum(loud) < 5:
                wrong.append((i, "silent"))
            continue
        measured += 1
        if not all(loud):
            wrong.append((i, "silent" if not any(loud) else "broken"))
            continue
        part = list(map(operator.mul, part, HANN))
        have = {f: decibel(math.hypot(*(sum(map(operator.mul, part, wave)) for wave in WAVES[f]))) for f in WAVES}
        off = {f: round(v) for f, v in have.items() if (abs(v - level) >= 1.5 if f in wanted else v >= -45)}
        other = max([other] + [v for f, v in have.items() if f not in wanted])
        if off:
            wrong.append((i, "%s dB" % off))
    if len(samples) // TICK < count - 4:
        wrong.append((len(samples) // TICK, "the sound ends %d ticks before the picture" % (count - len(samples) // TICK)))
    return measured, beside, wrong, other


CELLS = ("output 1 whole", "Program without overlays", "output 2 whole", "mix 2 without overlays")


def judge_grid(cells, straight, moving, rates):
    """Holds each picture of the grid to the recordings of outputs 1 to 3 on the same tick. `cells` has four shots a picture,
    `straight` the shots of the outputs and `moving` what walk says of them. A new picture shows the tick it is made for; a repeat
    is allowed only where the daemon said that it draws a grid less often. (what is wrong, pictures that differ, the tick of
    recorder 1 on which the grid's first picture lies, how many pictures are twice or missing in one of the files beside those that
    `walk` found, and where)"""
    off, odds = 0, []
    where, gaps = {n: {} for n in straight}, {n: set() for n in straight}
    for n, shots in straight.items():
        for i, shot in enumerate(shots):
            where[n].setdefault(shot[:2], i)
        for a, b in zip(shots, shots[1:]):
            if a[0] == b[0] and a[0] is not None:
                gaps[n] |= {(a[0], k) for k in range(a[1] + 1, b[1])}
    wrong, news, last = [], [], None
    for i, four in enumerate(cells):
        key = tuple(shot[:3] for shot in four)
        if key == last:
            continue
        last = key
        at = [where[n].get(shot[:2]) for n, shot in zip((1, 1, 2, 3), four)]
        if None in at and all(k is not None or shot[:2] in gaps[n] for k, n, shot in zip(at, (1, 1, 2, 3), four)):
            continue                            # the recording lacks just that picture, which `walk` counts
        if None in at:
            wrong.append("grid picture %d has a cell that is in no recording: %s" % (i, key))
        else:
            news.append((i, at))
    if not news:
        return wrong or ["the grid has no picture"], [], 0, 0, []
    usual = lambda values: collections.Counter(values).most_common(1)[0][0]
    shift = usual(at[1] - i for i, at in news)
    # The files run side by side. A picture that is missing in one of them moves it against the others from there on.
    now = [usual(at[1] - i for i, at in news[:20])] + [usual(at[k] - at[1] for _, at in news[:20]) for k in (2, 3)]
    for i, at in news:
        if at[0] != at[1]:
            wrong.append("grid picture %d: output 1 is picture %d of its recording, but Program beside it is picture %d" % (i, at[0], at[1]))
            continue
        this = [at[1] - i, at[2] - at[1], at[3] - at[1]]
        if this != now:
            off += max(abs(a - b) for a, b in zip(this, now))
            odds.append("grid picture %d is not of its own tick: grid, output 2 and output 3 lie %s pictures from output 1, before that %s" % (i, this, now))
            now = this
        for k, n in ((0, 1), (2, 2)):
            # At half size the two titles look the same.
            want, have = straight[n][at[k]].letters, cells[i][k].letters
            want, move = want[:6] + want[6].replace("q", "a") + want[7:], moving[n].get(at[k])
            odd = [c + 1 for c in range(8) if want[c] != have[c] and c + 1 != move]
            if odd:
                wrong.append("grid picture %d, %s: %s, but the recording of that output has %s" % (i, CELLS[k], have, want))
        for k in (1, 3):
            if cells[i][k].letters != "-" * 8:
                wrong.append("grid picture %d, %s: %s" % (i, CELLS[k], cells[i][k].letters))
    # The daemon draws a grid on each tick, or on each second, fourth or eighth that divides evenly. Which of them that are is
    # not said, so the one of eight is taken that fits best. What the status said twice held in between.
    made, repeats = {at[1] for _, at in news}, {i for i, (a, b) in enumerate(zip(straight[1][1:], straight[1]), 1) if a[:2] == b[:2]}
    due = set()
    rates = sorted(rates)
    ends = range(shift + 1, shift + len(cells) - 1)
    spans = [(a[0] + 3, b[0] - 3, a[1]) for a, b in zip(rates, rates[1:]) if a[1:] == b[1:]]
    missing = min(([i for a, b, every in spans for i in range(a, b) if (i + phase) % every == 0 and i in ends and i not in repeats and i not in made] for phase in range(8)), key=len)
    slowest = max([every for _, every, _ in rates], default=1)
    lazy = max(((b[0] - a[0], a[0]) for a, b in zip(news, news[1:])), default=(0, 0))
    tail = len(cells) - 1 - news[-1][0]
    if missing:
        off += len(missing)
        odds.append("the grid was not drawn on %d ticks on which the daemon said it draws it, such as %s" % (len(missing), missing[:5]))
    # Ticks that the show left out may fall on the one that was due.
    for long, start in (lazy, (tail, news[-1][0])):
        skipped = sum(i in repeats for i in range(start + shift, start + shift + long + 1))
        if long > slowest * (1 + skipped) + 1:
            off += long - slowest * (1 + skipped) - 1
            odds.append("the grid stands still for %d pictures from %d on; the daemon said it draws one tick in %d at worst, and left out %d" % (long, start, slowest, skipped))
    return wrong, news, shift, off, odds


def main():
    receivers = {3: lab.FfmpegListener(WORK, key="mix", name="mix"), 4: lab.FfmpegListener(WORK, key="grid", name="grid")}
    def edit(p):
        cards(p)
        p["audio_buses"].append({"id": {"value": 2}, "name": "Bus 2", "sends": []})
        ids = [o["id"]["value"] for o in p["outputs"]]
        must("a new show has outputs 1 to 4", ids == [1, 2, 3, 4], ids)
        p["stream_targets"] = [{"id": n, "name": "T%d" % n, "protocol": "Rtmp", "endpoint": "rtmp://127.0.0.1:%d/live" % r.port, "backup_endpoint": None, "key": r.key, "output": {"value": n}, "startup": "Stopped",
                                "running": False, "video_bitrate_kbps": 3000, "reconnect_delay_ms": 200, "reconnect_attempts": 50, "srt_latency_ms": None, "srt_passphrase": None} for n, r in receivers.items()]
    bundle = new_show("outputs", FPS, [(n, "Movie %d" % n, mark, LENGTH, tone) for n, (mark, tone) in MOVIES.items()], 1, 5, edit)
    for r in receivers.values():
        r.start()
    d = Daemon(bundle, "--record-program", CLIPS[1], "--record-program-2", CLIPS[2], "--record-output", "1", "--record-output-2", "2", "--allow-stream", "3", "--allow-stream", "4")
    for number, name in ((11, "Lower third"), (12, "Second title")):
        d.order("designs.create", title=str(number), name=name, preset="lower_third", width=W, height=H)
    d.order("titles.setFields", title="12", titleRevision=d.agent("titles.get", title="12")["titleRevision"], fields=[{"field": "3", "color": dict.fromkeys(("red", "green", "blue"), SECOND) | {"alpha": 255}}])
    titles = Titles(d)
    titles.change(live=False)
    d.order("mixes.configure", "edit,switch", mix=2, name="Two", program="3")
    d.remote("route", "set", "1", "1", "program", "--audio", "master", "--overlays", "all")
    d.remote("route", "set", "2", "2", "input:2", "--audio", "follow", "--overlays", "routed")
    d.remote("route", "set", "3", "3", "mix:2", "--audio", "follow", "--overlays", "channels:1,3")
    d.remote("route", "set", "4", "4", "grid:output:1,program,output:2,mix:2", "--audio", "bus:2")
    d.remote("mixer", "bus", "2", "gain", "-12")
    show = Show(d)
    for n in CHANNELS:
        d.order("overlayDesk.setTransition", channel=n, transition=EFFECT[n], frames=max(1, show.takes(n)))
        for output in ("2",) if n in show.routed else ():
            d.order("overlayDesk.setOutput", "edit,switch", channel=n, output=output, included=True)
        d.order("overlayDesk.enqueue", "switch", channel=n, input=str(QUEUED[n]), generation=show.generation[str(QUEUED[n])])
    d.order("overlayDesk.setAppearance", channel=8, position="bottom_right", border="thick_white")
    for n in (1, 2):
        d.post("/api/record/start", recorder=n)
    for n in receivers:
        d.post("/api/stream/start", target=n)
    def live():
        rows = json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"]
        return [(r["kind"], r["id"], r["state"]) for r in rows if r["state"] in ("live", "recording")]
    end = time.monotonic() + 40
    while len(live()) < 4:
        must("two recorders and two streams run", time.monotonic() < end, d.http("GET", "/api/media/status", key="viewer")[1])
        time.sleep(0.2)
    note("live: %s" % live())
    note("taken and put off through vMix: channels %s; through HTTP: %s" % tuple(", ".join(str(n) for n in DOOR if DOOR[n] == door) for door in ("vMix", "HTTP")))
    show.play(titles)
    must("the orders are done before the movies end", drawn(d) < LENGTH - 8 * FPS, "picture %d of %d" % (drawn(d), LENGTH))
    note("%d pictures drawn in %d ticks" % (drawn(d), d.status()["frame"]))
    # The grid first: what is in its last picture is then in all the other recordings.
    for n in sorted(receivers, reverse=True):
        d.post("/api/stream/stop", target=n)
    end = time.monotonic() + 30
    while len(live()) > 2 and time.monotonic() < end:
        time.sleep(0.1)
    d.stop()
    for r in receivers.values():
        r.end()
        CLIPS[3 if r.name == "mix" else 4] = r.takes()[-1]
    note("orders asked again: %s" % (d.again or "none"))
    with open(WORK + "/plan.json", "w") as f:
        json.dump({"plan": show.plan, "clips": CLIPS, "sent": titles.sent, "rates": RATES, "holes": d.holes(), "late": d.late, "starved": d.starved}, f)
    judge(show.plan, titles.sent, RATES, d.holes(), d.late, d.starved)


def wide(raw):
    """Whether the first line of the title is the wide text or the narrow one."""
    return sum(raw[y * W + x] > 150 for y in range(138, 150) for x in range(50, 72)) > 8


def judge(plan, sent, rates, reported, late, starved):
    """`reported`, `late` and `starved` are the daemon's own counts, for each file or movie: ticks that it left out, pictures that an
    encoder came too late for, ticks on which a movie had no picture. Every file is judged, whatever the others were like."""
    files = {1: "recorder 1", 2: "recorder 2", 3: "stream 3", 4: "stream 4"}
    waits = {1: starved.get(1, 0) + starved.get(5, 0), 2: starved.get(2, 0), 3: starved.get(3, 0)}
    may = lambda *some: sum(late.get(files[n], 0) + waits.get(n, 0) for n in some)
    note("the daemon's own counts: left out %s; late %s; movies without a picture %s" % (reported, late, starved or "none"))
    names = {1: "output 1 (Program, all channels)", 2: "output 2 (input 2, routed channels)", 3: "output 3 (mix 2, channels 1 and 3)"}
    shown, straight, moving, holes = [], {}, {}, {}
    for n, name in names.items():
        seen = straight[n] = []
        for raw in luma(whole_film(CLIPS[n]) if n < 3 else CLIPS[n]):
            seen.append(look(raw))
            if n == 1 and seen[-1].letters[6:7] == "a":
                now = (min(ACCENTS, key=lambda a: abs(accent(raw) - coded(a))), wide(raw))
                if not shown or shown[-1] != now:
                    shown.append(now)
        wrong, played, moving[n], off, where = walk(name, plan[n], seen)
        for line in wrong[:6] + where[:6]:
            note("WRONG " + line)
        judged("%s: every picture from the first to the last is one of its %d states in order, or one step of the one transition between two" % (name, len(plan[n])), wrong, off, off <= may(n),
              "%d pictures, %d of them different; the kind and the length of %d transitions: %s" % (len(seen), len(fresh(seen)[0]), len(played), ", ".join(played) or "none"))
        holes[n] = {i for i, (a, b) in enumerate(zip(seen[1:], seen), 1) if a[:2] == b[:2]}
    same = (reported.get("recorder 1", 0), reported.get("recorder 2", 0))
    more = {n: max(0, len(holes[n]) - reported.get(files[n], 0)) for n in names}
    judged("the recordings repeat a picture only where the daemon left out a tick", any(len(holes[n]) < same[n - 1] for n in (1, 2)), sum(more.values()), all(more[n] <= may(n) for n in names),
          "%s and %s repeated in the recordings, the daemon says %s; %d of %d in the stream" % (len(holes[1]), len(holes[2]), same, len(holes[3]), reported.get("stream 3", 0)))
    orders = [(a, bool(i % 2)) for i, a in enumerate(sent)]
    check("each edit of the title on air is in Program, text and colour in one picture, in the order they were made", shown == orders, "%d edits%s" % (len(orders), "" if shown == orders else ": %s, sent %s" % (shown, orders)))

    cells = [[look(raw, x, y, 2) for y in (0, H // 2) for x in (0, W // 2)] for raw in luma(CLIPS[4])]
    wrong, news, shift, off, where = judge_grid(cells, straight, moving, rates)
    for line in wrong[:6] + where[:6]:
        note("WRONG " + line)
    every = sorted({every for _, every, _ in rates})
    judged("output 4 (a grid): all four cells of each picture show what outputs 1 and 2, Program and mix 2 show on that same tick, and it is drawn as often as the daemon says", wrong, off, off <= may(1, 2, 3, 4),
          "%d pictures, %d of them different; the daemon drew a grid on one tick in %s" % (len(cells), len(news), ", ".join(map(str, every))))
    for k, n in ((0, 1), (2, 2)):
        there = {(cells[i][k].mark, cells[i][k].letters) for i, _ in news}
        never = [what for what, mark, letters, _ in plan[n] if (mark, letters[:6] + letters[6].replace("q", "a") + letters[7:]) not in there]
        note("states of output %d that no picture of the grid caught: %s" % (n, ", ".join(never) or "none"))

    # A sine at an eighth of full scale is -18 dB. Every movie is on Master, as audio does not follow video in a new show.
    holes[4] = {i - shift for i in holes[1]}
    every = [f for _, f in MOVIES.values()]
    few = []
    for n, name, wanted, level in ((1, "Master", every, -18), (2, "the sound of input 2", [700], -18), (3, "the sound of input 3, which mix 2 shows", [1100], -18), (4, "bus 2, 12 dB lower", every, -30)):
        count = len(cells) if n == 4 else len(straight[n])
        measured, beside, wrong, other = tones(sound(CLIPS[n]), count, holes[n], wanted, level)
        check("output %d carries %s%s on every tick that the show did not leave out" % (n, name, "" if wanted == every else " and no other tone"), not wrong,
              "%d ticks measured at %d dB%s, %d beside a hole have sound, %d holes%s" % (measured, level, "" if wanted == every else ", the loudest other tone at %.0f dB" % other, beside, len(holes[n]),
                                                                                        "; wrong: %d, %s" % (len(wrong), wrong[:8]) if wrong else ""))
        few += [n] if measured < 300 else []
    # `holes` are the daemon's own count, as checked above.
    judged("at least 300 ticks of sound are measured in each output", False, sum(len(holes[n]) for n in few), all(3 * len(holes[n]) > count - 300 for n in few), "not in %s" % few if few else "")


# ------------------------------------------------------------------ the judge judged

# What the daemon really drew, measured in a recording of Program (28 December 2026, commit 6bb42a657): for the six pictures of a
# transition how much of the overlay shows, 0 to 99, at twelve of the channel's spots, evenly spread over the list. `share` made
# none of this. The films below are made with `share`, so an error in it shows only here.
MEASURED = {
    ("take", 7): "080808080808080808080800 212121212121212121212100 363636363636363636363636 575757575757575757575757 727272727272727272727272 868686868686868686868686",
    ("take", 2): "141414141414141414141414 282828282828282828282828 424242424242424242424242 555555555555555555555555 696969696969696969696969 848484848484848484848484",
    ("take", 3): "000000000000000000000000 000000000000000000000000 000000000000000000000000 000000990000009900000099 000099990000999900009999 009999990099999900999999",
    ("take", 4): "000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000 999800009998000099980000",
    ("take", 5): "000000000000000000000000 000000000000000000990000 000000000000000000999900 000000000099990000999900 000000000099990099999900 009999999999999999999999",
    ("take", 6): "000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000 990000009900000000000000 999999009999990099990000",
    ("take", 8): "000000000000000000000000 980000000000000000000000 989898980000000000000000 989898989898000000000000 989898989898989898000000 989898989898989898989898",
    ("off", 2): "858585858585858585858585 717171717171717171717171 575757575757575757575757 424242424242424242424242 282828282828282828282828 151515151515151515151515",
    ("off", 3): "999999999999999999999900 999999009999990099990000 999900009999000099000000 990000009900000000000000 000000000000000000000000 000000000000000000000000",
    ("off", 4): "999900009999000099990000 000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000",
    ("off", 5): "009999999999999999999999 000000000099990099999900 000000000099990000999900 000000000000000000999900 000000000000000000990000 000000000000000000000000",
    ("off", 6): "999999009999990099990000 990000009900000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000 000000000000000000000000",
    ("off", 7): "828282828282828282828282 636363636363636363636363 393939393939393939393900 131313001313130013131300 000000000000000000000000 000000000000000000000000",
    ("off", 8): "999999999999999999999999 999999999999999999000000 999999999999000000000000 999999990000000000000000 990000000000000000000000 000000000000000000000000",
}


def against_measured():
    """Where the model is not what the daemon drew."""
    wrong = []
    for (word, n), row in MEASURED.items():
        picked = [SPOTS[n][round(k * (len(SPOTS[n]) - 1) / 11)] for k in range(12)]
        for step, text in enumerate(row.split(), 1):
            drew = [int(text[2 * k:2 * k + 2]) / 99 for k in range(12)]
            if n == 7:
                # It slides by 16 columns too, which bares its edge. So the middle value counts, as in `fits`.
                wanted, drew, picked = [(step if word == "take" else LONG - step) / LONG * title_moves(step, word == "take")], [statistics.median(drew)], ["its middle"]
            else:
                wanted = [shares(EFFECT[n], n, step, LONG, word == "take")[SPOTS[n].index(spot)] for spot in picked]
            wrong += ["%s %d, step %d at %s: %.2f, but the model says %.2f" % (word, n, step, spot, have, want) for spot, have, want in zip(picked, drew, wanted) if want is not None and abs(have - want) > 0.05]
    return wrong


def acted(plan, hold=20, spoil=None):
    """Shots of a show that keeps to `plan`, each state for `hold` pictures. `spoil` may change a transition: (channel, kind, long).
    A transition of one picture is a cut."""
    out, number = [], 40
    def add(mark, letters, move=None):
        nonlocal number
        number += 1
        have = {}
        for n in CHANNELS:
            under, c = below(mark, number, n), letters[n - 1]
            have[n] = under if c in "-?" else [WANT[n].get(c) or coded(shade(MIX_KEYS[n]))] * len(under)
            if move and move[0] == n:
                _, letter, kind, step, long, enters = move
                part = [share(kind, n, step, long, enters, x, y) or 0 for x, y in SPOTS[n]] if n < 7 or n == 8 else [(step if enters else long - step) / long * title_moves(step, enters)] * len(under)
                have[n] = [u + (WANT[n][letter] - u) * p for u, p in zip(under, part)]
        out.append(Shot(mark, number, letters, have))
    for i, (_, mark, letters, n) in enumerate(plan):
        if n:
            old = plan[i - 1][2]
            letter, enters = (letters[n - 1], True) if letters[n - 1] != "-" else (old[n - 1], False)
            kind, long = spoil[1:] if spoil and spoil[0] == n else (EFFECT[n], LONG)
            for step in range(1, long):
                add(mark, letters[:n - 1] + "?" + letters[n:], (n, letter, kind, step, long, enters))
        for _ in range(hold):
            add(mark, letters)
    return out


def self_test():
    """Recordings made up here. The right ones pass, and each with a fault in it is refused."""
    def expect(what, wrong, bad=True):
        must("self-test: %s is %s" % (what, "refused" if bad else "accepted"), bool(wrong) == bad, wrong[:3])
    def short(what, found, off):
        """All that is wrong is `off` pictures twice or missing, which the daemon's own count may explain."""
        must("self-test: %s is refused for %d pictures twice or missing, and for nothing else" % (what, off), not found[0] and found[3] == off, (found[0][:3], found[3:]))
    expect("the model, held to what a real daemon drew,", against_measured(), False)
    names, right_box = globals(), BOX
    names["BOX"] = (0, 0, W, H)                 # the fault that this check is for: a wipe over the canvas, not in the overlay's box
    shares.cache_clear()
    expect("a model that wipes channel 8 over the whole canvas", [w for w in against_measured() if " 8, " in w])
    names["BOX"] = right_box
    shares.cache_clear()
    rows, letters = [("the start", 8, "--------", 0)], ["-"] * 8
    for word, letter in (("take", "a"), ("next of", "q"), ("off", "-")):
        for n in CHANNELS:
            letters[n - 1] = letter
            rows.append(("%s %d" % (word, n), 8, "".join(letters), 0 if EFFECT[n] == "cut" else n))
    good = acted(rows)
    right = walk("x", rows, good)
    expect("a right recording", right[0] + right[4], False)
    # Each channel by itself: no other kind and no other length passes for the one that was ordered, a cut least of all.
    kinds = sorted({k for k in EFFECT.values() if k != "cut"})
    for n in CHANNELS:
        state = lambda letter: "-" * (n - 1) + letter + "-" * (8 - n)
        for word, old, new in (("take", "-", "a"), ("next of", "a", "q"), ("off", "q", "-")):
            pair = [("the start", 8, state(old), 0), ("%s %d" % (word, n), 8, state(new), 0 if EFFECT[n] == "cut" else n)]
            passes = lambda kind, long: not walk("x", pair, acted([*pair[:1], (*pair[1][:3], n)], 3, (n, kind, long)), lambda *_: "")[0]
            if EFFECT[n] == "cut":
                must("self-test: `%s %d` as a cut is accepted, and as a transition refused" % (word, n), passes("fade", 1) and not any(passes(kind, LONG) for kind in kinds))
                continue
            # The model has no other kind for the title.
            others = [(kind, long) for kind in (kinds if n != 7 else ["fade"]) for long in range(1, 2 * LONG + 1) if (kind, long) != (EFFECT[n], LONG)]
            must("self-test: `%s %d` as a %s of %d is accepted" % (word, n, EFFECT[n], LONG), passes(EFFECT[n], LONG))
            for kind, long in others:
                must("self-test: `%s %d` as a %s of %d is refused" % (word, n, kind, long), not passes(kind, long))
    foreign = Shot(20, 7, "mmmmmmmm", {n: [0] * len(SPOTS[n]) for n in CHANNELS})
    expect("a foreign picture before the first state", walk("x", rows, [foreign] * 40 + good)[0])
    mixed = lambda i, n: good[:i] + [good[i]._replace(letters=good[i].letters[:n - 1] + "?" + good[i].letters[n:])] + good[i + 1:]
    middle = next(i for i, s in enumerate(good) if s.letters[4] == "?")
    expect("channel 2 disturbed while channel 5 plays", walk("x", rows, mixed(middle, 2))[0])
    expect("a channel disturbed between two orders", walk("x", rows, mixed(middle - 5, 2))[0])
    off = next(i for i, s in enumerate(good) if s.letters.startswith("-?q"))
    expect("a channel that is cut off", walk("x", rows, [s for i, s in enumerate(good) if not (i >= off and s.letters.startswith("-?q"))])[0])
    for k in (30, 32, middle, middle + 1):
        short("a recording that lacks a picture", walk("x", rows, good[:k] + good[k + 1:]), 1)
        short("a recording with a late picture, the one before in its place,", walk("x", rows, good[:k] + good[k - 1:k] + good[k + 1:]), 1)
    waits = lambda k: good[:k] + [s._replace(number=s.number - 1, have={n: [a if s.letters[n - 1] != "-" else b for a, b in zip(s.have[n], below(s.mark, s.number - 1, n))] for n in CHANNELS}) for s in good[k:]]
    short("a transition that goes on while the movie below it waits", walk("x", rows, waits(middle + 1)), 1)
    expect("a transition of which most is missing", walk("x", rows, good[:middle] + good[middle + 4:])[0])
    expect("a foreign card beside a missing picture", walk("x", rows, mixed(middle - 5, 2)[:300] + good[301:])[0])
    expect("a recording that ends too early", walk("x", rows, good[:300])[0])

    plain = [Shot(8, s.number, "--------", {}) for s in good]
    two, three = [s._replace(mark=14) for s in good], [s._replace(mark=20, letters="--------") for s in good]
    title = lambda s: s._replace(letters=s.letters[:6] + s.letters[6].replace("q", "a") + s.letters[7:], have={})
    outputs, moves = {1: good, 2: two, 3: three}, {n: walk("x", rows, good)[2] for n in (1, 2)} | {3: {}}
    def grid(every, stop=None):
        ticks = [max(5, min(i, stop or i) // every * every) for i in range(5, len(good))]
        return [[title(good[i]), plain[i], title(two[i]), three[i]] for i in ticks]
    def rates(every):
        return [(i, every, int(every > 1)) for i in range(0, len(good) + 1, 10)]
    def faults(cells, every):
        wrong, _, _, off, where = judge_grid(cells, outputs, moves, rates(every))
        return wrong + where[:off]
    expect("a right grid", faults(grid(1), 1), False)
    expect("a grid drawn on one tick in 8, as the daemon says,", faults(grid(8), 8), False)
    expect("a grid drawn on one tick in 8 without a word of it", faults(grid(8), 1))
    expect("a grid drawn on one tick in 8 where the daemon says 4", faults(grid(8), 4))
    end = [[title(good[-1]), plain[-1], title(two[-1]), three[-1]]]
    expect("a grid that shows the first state all the time and then the last", faults([grid(1)[0]] * (len(good) - 6) + end, 8))
    expect("a grid that stands still at the end", faults(grid(8, 400), 8))
    late = [[row[0], old[1], *row[2:]] for row, old in zip(grid(1)[1:], grid(1))]
    expect("a grid whose nested output is one picture ahead of Program", faults(late, 1))
    lost = grid(1)[:200] + grid(1)[199:200] + grid(1)[201:]
    found = judge_grid(lost, outputs, moves, rates(1))
    must("self-test: a grid with one late picture is refused for that alone", not found[0] and found[3] == 1, (found[0][:3], found[3:]))
    wrong_card = [[row[0], row[1], row[2]._replace(letters="aaaaaaaa"), row[3]] for row in grid(1)]
    expect("a grid whose output 2 has other overlays than its recording", faults(wrong_card, 1))

    second = array.array("f", (0.125 * math.sin(2 * math.pi * 700 * i / 48000) for i in range(48000)))
    def play(silent=(), other=0.0, long=20):
        out = second * long
        for i in range(len(out)) if other else ():
            out[i] += other * math.sin(2 * math.pi * 1100 * i / 48000)
        for t, share in silent:
            out[t * TICK:t * TICK + int(TICK * share)] = array.array("f", bytes(4 * int(TICK * share)))
        return out
    count = 20 * FPS
    expect("unbroken sound", tones(play(), count, set(), [700], -18)[2], False)
    expect("sound with a hole where the daemon left out a tick", tones(play([(50, 1)]), count, {50}, [700], -18)[2], False)
    expect("a silent tick that the daemon does not know of", tones(play([(50, 1)]), count, set(), [700], -18)[2])
    expect("a broken tick that the daemon does not know of", tones(play([(50, 0.3)]), count, set(), [700], -18)[2])
    expect("a silent tick beside a hole", tones(play([(50, 1), (51, 1)]), count, {50}, [700], -18)[2])
    expect("sound that is silent most of the time", tones(play([(t, 1) for t in range(40, 280)]), count, set(), [700], -18)[2])
    expect("a foreign tone 24 dB below the right one", tones(play(other=0.0075), count, set(), [700], -18)[2])
    expect("sound that ends early", tones(play(long=10), count, set(), [700], -18)[2])
    print("PASS self-test of overlay_outputs", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        run("the self-test", self_test)
    try:
        run("overlay_outputs", main)
    finally:
        lab.end_all()
