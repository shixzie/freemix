"""What the live effect helper hears, picture by picture, against the sound that was recorded beside it.

Two shaders draw every reading that they get as stripes of grey: level, envelope, attack, eight bands, a spectrum and a
waveform. The left one listens to Program, the right one to a project bus on which two paths of the same input meet, so
it must read twice as much, and exactly as much if somebody gave it Program by mistake. The sound has silence, a click and one
tone for each band. What the stripes have to show is worked out here from the recorded samples of the picture before.
"""
import array
import cmath
import copy
from fractions import Fraction
import json
import math
import os
from pathlib import Path
import sys
import time
import wave

from data_daemon import BIN, Daemon, Run, need, read
from program_film import whole_film
from real_time import CannotJudge, kept, status, told

ROOT = Path(os.environ["FM_WORK"]).resolve()
RATE = 48_000
STRIPES, BINS, WAVES = 64, 32, 16
LEVEL, ENVELOPE, ATTACK, SIZED, BANDS, SPECTRUM, WAVEFORM = 2, 3, 4, 5, 6, 14, 46
# Of 255: rounding to a colour, the recorder's colour format and the smaller copy of the helper's picture.
SLACK = 4
STEP = 4900                 # samples, a little more than three pictures at 29.97: the pictures fall elsewhere in every cycle
CLICK, CLICK_AT = 0.4, STEP + 2000
TONE = 0.3
TONES = [93.75, 281.25, 562.5, 1125, 2250, 4500, 9000, 16500]    # one in each band, whose edges are 187.5 Hz and its doubles
CYCLE = STEP * (2 + len(TONES))
SECONDS = 6
SCENE, SHOW, WHITE, SOUND, MOVIE, BUSES = 45, 50, 52, 51, 54, (101, 102, 103)
TAPS = [("program", "Program", 1), ("bus", dict(Bus=dict(bus=103)), 2)]
SHADER = """/*{ "ISFVSN":"2", "INPUTS":[{"NAME":"inputImage","TYPE":"image"}, {"NAME":"wave","TYPE":"audio","MAX":16},
 {"NAME":"bins","TYPE":"audioFFT","MAX":32}] }*/
void main() {
    int n = int(floor(isf_FragNormCoord.x * 64.0));
    float v = 0.0;
    if (n == 2) v = freemix_Level;
    else if (n == 3) v = freemix_Envelope;
    else if (n == 4) v = freemix_Onset ? 1.0 : 0.0;
    else if (n == 5) v = IMG_SIZE(wave) == vec2(16.0, 1.0) && IMG_SIZE(bins) == vec2(32.0, 1.0) ? 0.5 : 0.0;
    else if (n >= 6 && n < 14) v = freemix_Bands[n - 6];
    else if (n >= 14 && n < 46) v = IMG_NORM_PIXEL(bins, vec2((float(n - 14) + 0.5) / 32.0, 0.5)).r;
    else if (n >= 46 && n < 62) v = IMG_NORM_PIXEL(wave, vec2((float(n - 46) + 0.5) / 16.0, 0.5)).r;
    gl_FragColor = n == 0 || n == 63 ? vec4(0.0, 0.0, 1.0, 1.0) : vec4(v, v, v, 1.0);
}
"""


# ---- the sound ----------------------------------------------------------------------------------------------------------------
def cycle():
    """Stereo samples of one cycle, from -1 to 1. Every other tone has its right side turned round: half of the sum is silence."""
    out = [0.0] * (2 * CYCLE)
    out[2 * CLICK_AT] = out[2 * CLICK_AT + 1] = CLICK
    for i, tone in enumerate(TONES):
        for n in range(STEP):
            value = TONE * math.sin(2 * math.pi * tone * n / RATE)
            at = 2 * ((i + 2) * STEP + n)
            out[at], out[at + 1] = value, -value if i % 2 else value
    return out


def boundaries(first, count, rate):
    """Where the blocks of the recorded pictures begin, on the show's clock and counted from the first recorded sample."""
    start = lambda n: math.floor(Fraction(n * RATE) / rate)
    return [start(first + i) - start(first) for i in range(count + 1)]


# ---- what the helper has to be told ---------------------------------------------------------------------------------------------
ROOTS = [cmath.exp(-2j * math.pi * i / 1024) for i in range(512)]


def transform(x):
    if len(x) == 1:
        return x
    even, odd, step = transform(x[::2]), transform(x[1::2]), 1024 // len(x)
    turned = [ROOTS[i * step] * v for i, v in enumerate(odd)]
    return [a + b for a, b in zip(even, turned)] + [a - b for a, b in zip(even, turned)]


def power(pcm):
    """The mean square of the block, shared out over 513 lines of 46.875 Hz, both sides together. In pieces of at most 1024."""
    total, out = len(pcm) // 2, [0.0] * 513
    pieces = (total + 1023) // 1024
    for piece in range(pieces):
        lo, hi = piece * total // pieces, (piece + 1) * total // pieces
        window = [0.54 - 0.46 * math.cos(2 * math.pi * (i * 1024 // (hi - lo)) / 1024) for i in range(hi - lo)]
        scale = (hi - lo) / (2 * total * 1024 * sum(w * w for w in window))
        for side in (0, 1):
            lines = transform([w * pcm[2 * (lo + i) + side] for i, w in enumerate(window)] + [0.0] * (1024 - hi + lo))
            for k, v in enumerate(lines):
                out[min(k, 1024 - k)] += abs(v) ** 2 * scale
    return out


def attacks(pcm, bounds, gain):
    """The blocks with the first sample from 0.05 on, at this gain, after 20 ms of silence. By the recorded sound alone."""
    found, quiet, block = set(), 0, 0
    for n in range(len(pcm) // 2):
        while n >= bounds[block + 1]:
            block += 1
        loud = gain * max(abs(pcm[2 * n]), abs(pcm[2 * n + 1]))
        if loud < 0.05:
            quiet += 1
            continue
        if quiet >= 960:
            found.add(block)
        quiet = 0
    return found


def envelopes(pcm, bounds):
    """The highest sample, let go with a time of 100 ms, at the end of every block. A silent block closes it. None before the first one."""
    fall, peak, known, out = math.exp(-1 / 4800), 0.0, False, []
    for lo, hi in zip(bounds, bounds[1:]):
        block = [abs(x) for x in pcm[2 * lo:2 * hi]]
        if max(block) == 0:
            peak, known = 0.0, True
        for i in range(0, len(block), 2):
            peak = max(peak * fall, block[i], block[i + 1])
        out.append(peak if known else None)
    return out


def step_at(pcm, bounds):
    """The step of the cycle that fills each block, or None. The click in the recorded sound says where the cycles begin."""
    clicks = [n for n in range(1, len(pcm) // 2 - 1) if abs(pcm[2 * n]) > 0.35 and pcm[2 * n - 2] == 0 == pcm[2 * n + 2]]
    need(clicks, "the recorded sound has no click")
    begin = (clicks[0] - CLICK_AT) % CYCLE
    need(all((n - CLICK_AT - begin) % CYCLE == 0 for n in clicks), f"the clicks came unevenly into the recording: {clicks}")
    out = []
    for lo, hi in zip(bounds, bounds[1:]):
        one, two = ((n - begin) % CYCLE // STEP for n in (lo, hi - 1))
        out.append(one if one == two else None)
    return out


def limited(value):
    """Readings end at full scale."""
    return min(1.0, value)


class Heard:
    """The recorded sound of every picture, and what an effect is told about it at some gain."""
    def __init__(self, pcm, rate, first, count):
        self.pcm, self.bounds = pcm, boundaries(first, count, rate)
        need(len(pcm) % 2 == 0 and abs(len(pcm) // 2 - self.bounds[-1]) <= 1, f"{len(pcm) // 2} samples for {count} pictures, not {self.bounds[-1]}")
        self.pcm = pcm[:2 * self.bounds[-1]]
        self.bounds[-1] = min(self.bounds[-1], len(pcm) // 2)
        self.envelopes, self.steps = envelopes(self.pcm, self.bounds), step_at(self.pcm, self.bounds)
        self.attacks = {gain: attacks(self.pcm, self.bounds, gain) for _, _, gain in TAPS}
        self.known = {}

    def block(self, n):
        return self.pcm[2 * self.bounds[n]:2 * self.bounds[n + 1]]

    def stripes(self, n, gain):
        """The stripes that have one right value, as {number: 0..1}."""
        if (n, gain) not in self.known:
            if n not in self.known:
                self.known[n] = power(self.block(n))
            self.known[n, gain] = self.work_out(n, gain, self.known[n])
        return self.known[n, gain]

    def work_out(self, n, gain, lines):
        block, out = self.block(n), {1: 0.0, SIZED: 0.5, 62: 0.0}
        out[LEVEL] = limited(gain * math.sqrt(sum(x * x for x in block) / len(block)))
        if self.envelopes[n] is not None:
            out[ENVELOPE] = limited(gain * self.envelopes[n])
        struck = self.attacks[gain]
        if n in struck or n - 1 not in struck:
            # Right after an attack a second one could be told or not: nothing says that it must not.
            out[ATTACK] = float(n in struck)
        edges = [0] + [4 << i for i in range(7)] + [513]
        for i in range(8):
            out[BANDS + i] = limited(gain * math.sqrt(sum(lines[edges[i]:edges[i + 1]])))
        for i in range(BINS):
            out[SPECTRUM + i] = limited(gain * math.sqrt(max(lines[i * 513 // BINS:(i + 1) * 513 // BINS])))
        mono = [gain * (block[i] + block[i + 1]) / 2 for i in range(max(0, len(block) - 2048), len(block), 2)]
        for i in range(WAVES):
            part = mono[i * len(mono) // WAVES:(i + 1) * len(mono) // WAVES]
            out[WAVEFORM + i] = 0.5 + 0.5 * sum(part) / len(part)
        return out


NAMES = {1: "the gap", LEVEL: "level", ENVELOPE: "envelope", ATTACK: "attack", SIZED: "the size of the sound textures", 62: "the gap"}


def name_of(stripe):
    if stripe in NAMES:
        return NAMES[stripe]
    base, what = max((b, w) for b, w in ((BANDS, "band"), (SPECTRUM, "spectrum"), (WAVEFORM, "waveform")) if b <= stripe)
    return f"{what} {stripe - base}"


# ---- the judge ----------------------------------------------------------------------------------------------------------------
def judge(what, rows, heard, frames, gain):
    """`rows` are the stripes of each recorded picture, counted from the recording's first one; `frames` those to be judged."""
    drawn = plain = clicks = silent = 0
    tones, wrong = [0] * len(TONES), {}
    for n in frames:
        row = rows[n]
        if all(min(p) >= 253 for p in row):
            plain += 1
            continue
        need(all(r <= 4 and g <= 4 and b >= 250 for r, g, b in (row[0], row[63])), f"{what}: picture {n} is neither the helper's nor the plain one: {row[0]}, {row[63]}")
        drawn += 1
        # The helper's picture belongs to the block of the picture before.
        for stripe, value in heard.stripes(n - 1, gain).items():
            if max(abs(c - 255 * value) for c in row[stripe]) > SLACK:
                wrong.setdefault(name_of(stripe), []).append((n, row[stripe], round(255 * value)))
        step, seen = heard.steps[n - 1], [p[1] for p in row]
        clicks += n - 1 in heard.attacks[gain] and seen[ATTACK] >= 250
        silent += max(seen[LEVEL:SIZED] + seen[BANDS:WAVEFORM]) <= 1
        if step is not None and step >= 2:
            # By the tone that was played, not by the arithmetic above.
            bands, own = seen[BANDS:SPECTRUM], step - 2
            loud = 255 * gain * TONE / math.sqrt(2)
            far = [v for i, v in enumerate(bands) if abs(i - own) > 1]
            if bands[own] != max(bands) or abs(bands[own] - loud) > 0.12 * loud or max(far) > 0.08 * loud:
                wrong.setdefault(f"the tone of {TONES[own]} Hz", []).append((n, bands, own))
            tones[own] += 1
    said = "; ".join(f"{name} in {len(them)}, first in picture {them[0][0]}: {them[0][1]}, not {them[0][2]}" for name, them in sorted(wrong.items(), key=lambda r: -len(r[1]))[:6])
    need(not wrong, f"{what}: {len(wrong)} kinds of readings are wrong in {drawn} pictures of the helper: {said}")
    if drawn < len(frames) // 2 or min(tones) < 3 or clicks < 3 or silent < 3:
        raise CannotJudge(f"{what}: the helper drew no wrong reading, but only {drawn} of {len(frames)} pictures: {tones} of the tones, {clicks} attacks, {silent} of silence")
    return drawn, plain, clicks, silent


# ---- the show -----------------------------------------------------------------------------------------------------------------
def new_show(path, rate, w, h, load):
    read(BIN + "/freemix-cli", "new", path)
    assets = path / "assets"
    assets.mkdir(exist_ok=True)
    read("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=c=white:s={w}x{h}", "-frames:v", "1", assets / "white.png")
    one = array.array("h", (round(32767 * x) for x in cycle()))
    if sys.byteorder == "big":
        one.byteswap()
    with wave.open(str(assets / "sound.wav"), "wb") as f:
        f.setparams((2, 2, RATE, 0, "NONE", ""))
        f.writeframes(one.tobytes() * 60)
    kinds = [(SHOW, dict(Scene=dict(scene_id=dict(value=SCENE), audio_source=None))), (SOUND, dict(Media=dict(asset_uri="asset://sound.wav"))),
             (WHITE, dict(Image=dict(config=dict(asset_uri="asset://white.png"))))]
    for i in range(2 if load else 0):
        read("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"testsrc2=s={w}x{h}:r={rate.numerator}/{rate.denominator}:d=4,hue=h={90 * i}",
             "-c:v", "mpeg4", "-q:v", "4", "-g", "15", "-pix_fmt", "yuv420p", assets / f"movie{i}.mp4")
        kinds.append((MOVIE + i, dict(Media=dict(asset_uri=f"asset://movie{i}.mp4", playback=dict(end_action="Loop")))))
    whole = json.loads((path / "project.json").read_text())
    p = whole["project"]
    fps = dict(num=rate.numerator, den=rate.denominator)
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims=dict(width=w, height=h), rate=fps)
    p["main_mix"].update(desired_program=dict(value=SHOW), desired_preview=dict(value=1))
    p["automix"].update(enabled=False)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    for number, kind in kinds:
        p["inputs"].append(dict(copy.deepcopy(row), id=dict(value=number), name=f"Test {number}", kind=kind))
        mine = dict(copy.deepcopy(strip), input=dict(value=number))
        mine["state"].update(follow_video=False, muted=number != SOUND)
        mine["state"]["sends"]["master"] = True
        p["input_audio_strips"].append(mine)
    # Two paths of the whole mix meet on the third bus, which no output has.
    p["audio_buses"].extend(dict(id=dict(value=i), name=f"Bus {i}", sends=[] if i == BUSES[2] else [dict(destination=dict(value=BUSES[2]))]) for i in BUSES)
    # The load lies below: six moving pictures, turned and corrected, in the lower half.
    layers = [dict(id=dict(value=10 + i), name=f"Movie {i}", source=dict(Input=dict(id=dict(value=MOVIE + i % 2))), enabled=True, z_order=i, opacity=230,
                   effects=[dict(name="brightness_contrast", parameters=[6, 12]), dict(name="saturation", parameters=[15])],
                   geometry=dict(translation_x=w * (i % 3) // 3, translation_y=h // 2 + h * (i // 3) // 8, width=w // 3, height=h // 3, tilt_millidegrees=3000 * (i % 2)))
              for i in range(6 if load else 0)]
    for i, (key, tap, _) in enumerate(TAPS):
        layers.append(dict(id=dict(value=i + 1), name=key, source=dict(Input=dict(id=dict(value=WHITE))), enabled=True, z_order=20 + i, opacity=255,
                           geometry=dict(translation_x=i * w // 2, translation_y=0, width=w // 2, height=h // 2),
                           modulation=dict(routes=[], audio=dict(tap=tap), visual=dict(key=key, on=True, sound=True, values=[]))))
    p["scenes"].append(dict(id=dict(value=SCENE), name="Readings", layers=layers, background=dict(red=0, green=0, blue=0, alpha=255)))
    (path / "project.json").write_text(json.dumps(whole))


def new_grant(root):
    where = root / "selected"
    where.mkdir(mode=0o700)
    (where / "readings.fs").write_text(SHADER)
    grant = root / "visuals.json"
    grant.write_text(json.dumps(dict(version=1, program=str(Path(BIN).resolve() / "freemix-fx-host"), slots=[
        dict(scene=SCENE, layer=i + 1, input=WHITE, key=key, folder=str(where), leaf="readings.fs", software=True, inputs=1, audio=tap)
        for i, (key, tap, _) in enumerate(TAPS)])))
    grant.chmod(0o600)
    return grant


def numbers(d):
    """The show's own figures, one for each name and slot."""
    return {(r["metric"], r.get("subject", "")): int(r["value"]) for r in d.agent("stats.get", {})["rows"] if r["metric"].startswith("show.") and str(r.get("value", "")).isdigit()}


def stripes_of(video, w, h):
    """The middle of every stripe in the middle row of the two helpers' pictures, for each recorded picture."""
    raw = read("ffmpeg", "-nostdin", "-v", "error", "-i", video, "-vf", f"format=rgb24,crop={w}:1:0:{h // 4}", "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    need(len(raw) % (3 * w) == 0 and raw, f"{len(raw)} bytes of pictures")
    out = []
    for side in range(2):
        at = [3 * (side * w // 2 + (2 * n + 1) * w // (4 * STRIPES)) for n in range(STRIPES)]
        out.append([[tuple(raw[line + x:line + x + 3]) for x in at] for line in range(0, len(raw), 3 * w)])
    return out


def exercise(name, rate, w, h, load=False):
    root = ROOT / name
    root.mkdir()
    show, video, plan = root / "sound.freemix", root / "readings.mkv", Run(root)
    new_show(show, rate, w, h, load)
    grant = new_grant(root)
    try:
        d = Daemon(plan, str(show), "--visual-plugins", str(grant), "--record-program", str(video), "--record-codec", "ffv1", "--record-wav", "--record-on-start", pin_cores=0)
        limit = time.monotonic() + 30
        while True:
            now = numbers(d)
            done = [now.get(("show.visual_processed", f"{i + 1}.{key}"), 0) for i, (key, _, _) in enumerate(TAPS)]
            if min(done) >= 40:
                break
            if time.monotonic() > limit:
                if load:
                    raise CannotJudge(f"under this load the helpers drew {done} pictures in 30 s")
                d.bad(f"the helpers do not draw: {done}")
            time.sleep(0.2)
        need(now.get(("show.signal_taps", "")) == len(TAPS), f"{now.get(('show.signal_taps', ''))} meters for {len(TAPS)} taps")
        first, begin = kept(d), status(d)["frame"]
        time.sleep(SECONDS)
        end = status(d)["frame"] - 1
        after = numbers(d)
        kept(d, first)
        d.stop()
    finally:
        plan.close()
    need(after.get(("show.modulation_faults", ""), 0) == 0, "the analysis failed")
    sound, = root.glob("*.wav")
    pcm = array.array("f", read("ffmpeg", "-v", "error", "-i", sound, "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"))
    sides = stripes_of(whole_film(video), w, h)
    heard = Heard(pcm, rate, first, len(sides[0]))
    frames, told_of = range(begin - first, end - first + 1), []
    for i, ((key, _, gain), rows) in enumerate(zip(TAPS, sides)):
        drawn, plain, clicks, silent = judge(f"{name}, {key}", rows, heard, frames, gain)
        told_of.append(f"{key} {drawn} drawn and {plain} plain, {clicks} attacks, {silent} silent, {after.get(('show.visual_us', f'{i + 1}.{key}'))} us")
    video.unlink()
    print(f"PASS {name}: {w}x{h} at {float(rate):.2f}{', two films in six layers below' if load else ''}: {'; '.join(told_of)}; every reading is that of the picture before; "
          f"analysis {after.get(('show.modulation_us', ''))} us a picture", flush=True)


def main():
    fast, half = Fraction(60_000, 1_001), Fraction(30_000, 1_001)
    if sys.argv[1:] == ["load"]:
        w, h = (int(n) for n in os.environ.get("HELPER_SIZE", "1920x1080").split("x"))
        exercise("load", Fraction(os.environ.get("HELPER_FPS", half)), w, h, load=True)
    else:
        exercise("half", half, 640, 360)
        exercise("full", fast, 640, 360)


if __name__ == "__main__":
    told(main)
