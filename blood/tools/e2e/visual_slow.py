"""A slow effect is taken off its layer and comes back, and an edited shader waits until its effect is drawn.

Three ISF filters on three layers of one recorded scene. `heavy` has a control that makes it slow, `calm` beside it must
not suffer, and the file of `look` is edited while the scene is off the air.
"""
import copy
import json
import os
import re
import time
from pathlib import Path

from data_daemon import BIN, Daemon, Run, need, read, recorder
from modulation_daemon import H, ROOT, SCENE, W, fixture
from program_film import whole_film

FPS = 30000
KEYS = ("heavy", "calm", "look")
CENTRES = (40, 120, 200)
PLAIN, GREY, BLACK = (255, 255, 255), (128, 128, 128), (0, 0, 0)
HEAVY, CALM = (255, 64, 128), (64, 255, 128)
OLD, SKIPPED, NEW = (64, 128, 255), (255, 0, 64), (128, 255, 0)
SLOW, OK = 3, 2
WAITS = "shader edit waits for airtime"
# Longer than the 30 s that an edit has for its own warm-up.
OFF_AIR = 32
# Each of the control's 20 steps doubles the work, from none at 0. What it computes moves the colour by less than one code.
HEAVY_SHADER = """/*{"ISFVSN":"2","INPUTS":[{"NAME":"inputImage","TYPE":"image"},
  {"NAME":"load","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0.0}]}*/
void main() {
    float x = IMG_THIS_PIXEL(inputImage).r;
    int rounds = int(exp2(load * 20.0) + 0.5) - 1;
    for (int i = 0; i < rounds; i++) x = fract(sin(x + 1.0) * 1.5);
    gl_FragColor = vec4(1.0, 0.25, 0.5 + x * 0.0005, 1.0);
}
"""


def solid(rgb, extra=""):
    words = ", ".join(f"{c / 255:.6f}" for c in rgb)
    return ('/*{"ISFVSN":"2","INPUTS":[{"NAME":"inputImage","TYPE":"image"}]}*/\n'
            "void main() {\n"
            f"    gl_FragColor = vec4({words}, IMG_THIS_PIXEL(inputImage).a){extra};\n"
            "}\n")


def save(path, text):
    """As an editor does: the whole file at once under the same name."""
    part = path.with_suffix(".part")
    part.write_text(text)
    os.replace(part, path)


def setup():
    show = Path(fixture(ROOT, FPS))
    path = show / "project.json"
    doc = json.loads(path.read_text())
    project = doc["project"]
    source = project["scenes"][-1]["layers"][0]
    project["scenes"][-1]["layers"] = [
        dict(copy.deepcopy(source), id=dict(value=i + 1), name=key, z_order=i, opacity=255,
             geometry=dict(translation_x=i * W // 4, width=W // 4, height=H),
             modulation=dict(routes=[], visual=visual(i, 0)))
        for i, key in enumerate(KEYS)]
    # Off the air one grey covers everything, also where the scene is black.
    next(row for row in project["inputs"] if row["id"]["value"] == 4)["kind"] = "Color"
    path.write_text(json.dumps(doc))
    where = ROOT / "selected"
    where.mkdir(mode=0o700)
    for key, text in zip(KEYS, (HEAVY_SHADER, solid(CALM), solid(OLD))):
        save(where / f"{key}.fs", text)
    slots = [dict(scene=SCENE, layer=i + 1, input=52, key=key, folder=str(where), leaf=f"{key}.fs",
                  software=True, inputs=1, follow=key == "look") for i, key in enumerate(KEYS)]
    grants = ROOT / "visuals.json"
    grants.write_text(json.dumps(dict(version=1, program=str(Path(BIN).resolve() / "freemix-fx-host"), slots=slots)))
    grants.chmod(0o600)
    return str(show), str(grants), where / "look.fs"


def visual(i, load):
    return dict(key=KEYS[i], on=True, sound=False, values=[dict(index=0, millionths=load)] if i == 0 else [])


def set_load(d, step):
    d.agent("scenes.setModulation", dict(scene=str(SCENE), layer="1",
                                         modulation=dict(routes=[], visual=visual(0, step * 50000))), "edit")


def look_at(d):
    """The numbers of each effect by its key, with the words that the operator reads under `notice`."""
    rows, words = {}, {}
    for row in d.agent("stats.get", {})["rows"]:
        name, subject = row["metric"], row.get("subject", "")
        if name == "show.visual_notice":
            words[int(row["value"])] = subject
        elif name.startswith("show.visual_") and "." in subject:
            rows.setdefault(subject.split(".", 1)[1], {})[name[12:]] = int(row["value"])
    for i, key in enumerate(KEYS):
        rows.setdefault(key, {})["notice"] = words.get(i + 1, "")
    return rows


def until(d, check, why, seconds=20):
    end = time.monotonic() + seconds
    while True:
        rows = look_at(d)
        if check(rows):
            return rows
        if time.monotonic() >= end:
            d.bad(f"{why}: {rows}")
        time.sleep(0.15)


def frame_now(d):
    status, raw = d.http("GET", "/api/media/status")
    need(status == 200, (status, raw[:300]))
    return json.loads(raw)["frame"]


def log_line(d, pattern):
    """The worker writes its lines a moment after the state has changed."""
    end = time.monotonic() + 5
    while not (found := re.findall(pattern, Path(d.log).read_text())) and time.monotonic() < end:
        time.sleep(0.1)
    need(len(found) == 1, f"{len(found)} log lines, one wanted: {pattern}")
    return found[0]


def slow_effect(d):
    """Doubles the work until the effect is taken off, so that the machine's speed does not matter."""
    until(d, lambda r: all(r[k].get("processed", 0) >= 35 for k in KEYS), "the effects did not warm up")
    before = frame_now(d)
    for step in range(1, 20):
        set_load(d, step)
        time.sleep(1.2)
        rows = look_at(d)
        need(rows["heavy"]["state"] in (OK, SLOW), f"step {step}: the helper failed instead of being slow: {rows}")
        if rows["heavy"]["state"] == SLOW:
            break
    else:
        d.bad(f"the heavy effect was never taken off: {rows}")
    until(d, lambda r: "too slow" in r["heavy"]["notice"], "the operator is not told", 5)
    # Far from the edge: at the first step its pictures may be in time now and then.
    set_load(d, step + 1)
    last_us, budget = log_line(d, r"visual effect heavy\.fs: too slow, its layer is plain: the last picture took (\d+) us of (\d+)")
    need(int(last_us) > int(budget), f"taken off for {last_us} us of {budget}")
    off = frame_now(d)
    shown = look_at(d)
    time.sleep(3)
    rows = look_at(d)
    on = frame_now(d)
    need(rows["heavy"]["processed"] == shown["heavy"]["processed"], f"a slow effect was shown again: {shown} {rows}")
    need(rows["heavy"]["sent"] > shown["heavy"]["sent"], f"a slow effect gets no pictures, so it can never come back: {rows}")
    need(rows["calm"]["state"] == OK, f"the effect beside it fell too: {rows}")
    set_load(d, 0)
    began = time.monotonic()
    until(d, lambda r: r["heavy"]["state"] == OK and not r["heavy"]["notice"]
          and r["heavy"]["processed"] >= rows["heavy"]["processed"] + 30, "the effect did not come back, or the words stayed")
    log_line(d, r"visual effect heavy\.fs: keeps up again and is shown")
    print(f"taken off at step {step} after a picture of {last_us} us of {budget}, back {time.monotonic() - began:.1f} s after "
          "the load was gone", flush=True)
    return dict(before=before, off=off, on=on, back=frame_now(d))


def take_away(d):
    """Off the air, and out of Preview too, so that nobody draws the scene."""
    d.cut(4)
    d.serial += 1
    status, raw = d.http("POST", "/api/switch/preview", dict(input=1, idempotency_key=f"away-{d.port}-{d.serial}"))
    need(status == 200, (status, raw[:200]))
    time.sleep(1.5)
    first = look_at(d)["look"]["sent"]
    time.sleep(1.5)
    need(look_at(d)["look"]["sent"] == first, "the scene is still drawn, so nothing can wait")


def back_on_air(d):
    """In one step, see the head of visual_slow.sh. A refused one has drawn nothing, so it can be tried again."""
    end, key = time.monotonic() + 15, None
    while d.program() != 50:
        if key is None:
            d.serial += 1
            key = f"back-{d.port}-{d.serial}"
        status, raw = d.http("POST", "/api/switch/transition", dict(kind="fade", input=50, duration_ms=33, idempotency_key=key))
        # 503 can also mean that it is still being done: the same key asks for that one again.
        need(status in (200, 409, 503), (status, raw[:200]))
        if status == 409:
            key = None
        need(time.monotonic() < end, f"the scene did not go back on the air: {status} {raw[:200]}")
        time.sleep(0.1)


def waiting_edit(d, shader):
    take_away(d)
    save(shader, solid(SKIPPED))
    told = until(d, lambda r: r["look"]["notice"] == WAITS, "the operator is not told that the edit waits")
    time.sleep(OFF_AIR)
    rows = look_at(d)
    need(rows["look"] == told["look"], f"the edit did not wait for {OFF_AIR} s: {told['look']} {rows['look']}")
    need(rows["look"]["reloads"] == 0 and rows["look"]["refused"] == 0, f"an edit was used off the air: {rows}")
    # A newer save takes its place. This one does not compile, and that is told at once.
    save(shader, solid(SKIPPED, " * missingInk"))
    rows = until(d, lambda r: r["look"]["refused"] == 1, "a compile error is not told off the air")
    words = rows["look"]["notice"]
    need(words.startswith("ISF compile error at 0:3") and "missingInk" in words, f"the error lacks its line or its words: {words!r}")
    save(shader, solid(NEW))
    until(d, lambda r: r["look"]["notice"] == WAITS, "the corrected edit does not wait")
    away = frame_now(d)
    back_on_air(d)
    rows = until(d, lambda r: r["look"]["reloads"] == 1, "the edit was not used on the air")
    need(not rows["look"]["notice"] and rows["look"]["refused"] == 1, f"wrong end of the edit: {rows}")
    time.sleep(2)
    print(f"an edit waited {OFF_AIR} s, a broken one was refused with {words!r}, and the corrected one went on the air", flush=True)
    return dict(away=away, end=frame_now(d))


def near(a, b):
    return all(abs(x - y) <= 3 for x, y in zip(a, b))


def pixel(raw, n, x):
    start = 3 * (W * n + x)
    return tuple(raw[start:start + 3])


def names(raw, first, last, x, known):
    """What layer it is in each picture: the name of a known colour, else the colour."""
    out = []
    for n in range(first, last):
        seen = pixel(raw, n, x)
        out.append(next((name for name, rgb in known.items() if near(seen, rgb)), seen))
    return out


def judge_slow(raw, at):
    heavy = lambda a, b: names(raw, a, b, CENTRES[0], dict(plain=PLAIN, effect=HEAVY))
    # Pictures that were on their way to the recorder when the numbers were read.
    slack = 6
    whole = heavy(at["before"], at["back"])
    strange = {x for x in whole if x not in ("plain", "effect")}
    need(not strange, f"the slow layer showed something else: {sorted(strange)[:4]}")
    need(whole[:10].count("effect") >= 8, f"the effect was not on the air before: {whole[:10]}")
    off = heavy(at["off"] + slack, at["on"])
    need(len(off) >= 60 and set(off) == {"plain"},
         f"{off.count('effect')} of {len(off)} pictures of an effect that had been taken off")
    late = whole[at["on"] - at["before"]:]
    back = late.index("effect") if "effect" in late else len(late)
    need(late[back:].count("effect") >= 25, "the effect did not come back on the air")
    need(back >= 50, f"shown again after {back} pictures, before 50 were in time")
    gaps = late[back:].count("plain")
    need(gaps <= 3, f"{gaps} plain pictures after it came back: it flickers")
    calm = names(raw, at["before"], at["back"], CENTRES[1], dict(plain=PLAIN, effect=CALM))
    need(calm.count("effect") + calm.count("plain") == len(calm), "the layer beside it showed something else")
    need(calm.count("effect") >= len(calm) * 0.9, f"the effect beside it had {calm.count('effect')} of {len(calm)} pictures")
    print(f"{len(off)} plain pictures while it was too slow, {late[back:].count('effect')} after it came back, "
          f"{calm.count('effect')} of {len(calm)} beside it")


def judge_edit(raw, at):
    start = next((n for n in range(at["away"], at["end"]) if near(pixel(raw, n, W - 20), BLACK)), None)
    need(start is not None, "the scene never came back on the air")
    look = names(raw, start, at["end"], CENTRES[2], dict(plain=PLAIN, old=OLD, skipped=SKIPPED, new=NEW))
    strange = {x for x in look if x not in ("plain", "old", "new")}
    need(not strange, f"the edited layer showed {sorted(map(str, strange))[:4]}")
    need("old" in look and "new" in look, f"no change on the air: {sorted(set(look))}")
    opened, turned = look.index("old"), look.index("new")
    need(opened <= 3, f"{opened} plain pictures before the old shader")
    need("old" not in look[turned:], "the old shader came back")
    plain = look[opened:].count("plain")
    need(plain <= 3, f"{plain} plain pictures while the edit was taken over")
    need(look[turned:].count("new") >= 25, "too few pictures of the edited shader")
    print(f"{look.count('old')} pictures of the old shader, then the new one, {plain} plain in between")


def main():
    plan = Run(ROOT)
    show, grants, shader = setup()
    video = ROOT / "slow.mkv"
    try:
        d = Daemon(plan, show, "--visual-plugins", grants, "--record-program", str(video), "--record-codec", "ffv1",
                   "--record-on-start")
        until(d, lambda r: r["heavy"].get("processed", 0) > 0, "no effect ran")
        first = recorder(d)
        slow = slow_effect(d)
        edit = waiting_edit(d, shader)
        need(recorder(d) == first, "the recording lost its origin, so a picture came too late")
        d.stop()
        recording = whole_film(video)
        raw = read("ffmpeg", "-v", "error", "-i", recording, "-vf", f"format=rgb24,crop={W}:1:0:{H // 2}",
                   "-fps_mode", "passthrough", "-f", "rawvideo", "-")
        need(len(raw) % (3 * W) == 0, "a partial picture")
        judge_slow(raw, {k: v - first for k, v in slow.items()})
        judge_edit(raw, {k: v - first for k, v in edit.items()})
    finally:
        plan.close()


if __name__ == "__main__":
    main()
