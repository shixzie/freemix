"""Prove the helper boundary at the recorded Program, using only generated fixtures."""
import array
import copy
import json
import os
import shutil
import time
from pathlib import Path
from program_film import whole_film

from data_daemon import BIN, Daemon, Run, need, read, recorder
from modulation_daemon import H, RATE, ROOT, SCENE, W, fixture, layers, levels

FPS = 30000
# FM_EFFECTS_GPU=1: drawn by the driver of the graphics card, behind the same rules. Everywhere else it is Mesa's software.
SOFTWARE = os.environ.get("FM_EFFECTS_GPU") != "1"
SLOTS = ("mirror", "generator", "mix", "level")
SHADER = """/*{
  "ISFVSN":"2",
  "INPUTS":[{"NAME":"inputImage","TYPE":"image"},
            {"NAME":"fill","TYPE":"float","MIN":0,"MAX":1,"DEFAULT":0.0},
            {"NAME":"wave","TYPE":"audio"},
            {"NAME":"bins","TYPE":"audioFFT","MAX":8}]
}*/
void main() {
    vec4 src = IMG_THIS_PIXEL(inputImage);
    bool sized = IMG_SIZE(wave) == vec2(1024,1) && IMG_SIZE(bins) == vec2(8,1);
    gl_FragColor = vec4(fill, freemix_Level, sized ? 0.25 : 0.0, src.a);
}
"""


def setup():
    show = Path(fixture(ROOT, FPS))
    path = show / "project.json"
    doc = json.loads(path.read_text())
    project = doc["project"]
    source = project["scenes"][-1]["layers"][0]
    project["scenes"][-1]["layers"] = [
        dict(copy.deepcopy(source), id=dict(value=i + 1), name=key, z_order=i, opacity=255,
             geometry=dict(translation_x=i * W // 4, width=W // 4, height=H))
        for i, key in enumerate(SLOTS)]
    read("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "color=c=black:s=32x32",
         "-frames:v", "1", show / "assets" / "black.png")
    project["inputs"].append(dict(copy.deepcopy(project["inputs"][-1]), id=dict(value=53),
                                  name="Second image", kind=dict(Image=dict(config=dict(asset_uri="asset://black.png")))))
    project["input_audio_strips"].append(dict(copy.deepcopy(project["input_audio_strips"][-1]), input=dict(value=53)))
    path.write_text(json.dumps(doc))
    where = ROOT / "selected"
    where.mkdir(mode=0o700)
    slots = []
    for i, name in enumerate(SLOTS):
        leaf = name + (".so" if i < 3 else ".fs")
        if i == 3:
            (where / leaf).write_text(SHADER)
        else:
            flags = ["-DFM_FAILURES"] if i == 1 else []
            read("cc", "-std=c11", "-Wall", "-Wextra", "-Werror", "-shared", "-fPIC", "-DFM_SHOW_CLOCK",
                 f"-DFM_ROLE={i}", *flags, "-o", where / leaf, "tools/e2e/ffgl_fixture.c", "-l:libGL.so.1")
        slots.append(dict(scene=SCENE, layer=i + 1, input=52, key=name, folder=str(where), leaf=leaf,
                          software=SOFTWARE, inputs=(1, 0, 2, 1)[i]))
    slots[2]["other"] = 53
    slots[3]["audio"] = "Program"
    grants = ROOT / "visuals.json"
    grants.write_text(json.dumps(dict(version=1, program=str(Path(BIN).resolve() / "freemix-fx-host"), slots=slots)))
    grants.chmod(0o600)
    make_roles(show, doc, slots, grants)
    return str(show), str(grants)


def make_roles(show, doc, slots, grants):
    # The same files must work as an ordinary Program input and an actual
    # switcher transition without sending the control scene to Program.
    roles = ROOT / "roles.freemix"
    shutil.copytree(show, roles)
    project = doc["project"]
    project["main_mix"].update(desired_program=dict(value=4), desired_preview=dict(value=53))
    next(row for row in project["inputs"] if row["id"]["value"] == 4)["kind"] = "Color"
    for i in (1, 2):
        layer = project["scenes"][-1]["layers"][i]
        layer.update(source=dict(Input=dict(id=dict(value=4))), modulation=dict(routes=[], visual=dict(
            key=SLOTS[i], on=True, sound=False, values=[dict(index=0, millionths=500000)])))
    (roles / "project.json").write_text(json.dumps(doc))
    selected = json.loads(grants.read_text())
    selected["slots"] = [dict(slots[1], point="Input", input=4),
                         dict(slots[2], point=dict(Transition=dict(mix=1, progress=0)), input=4)]
    local = ROOT / "roles.json"
    local.write_text(json.dumps(selected))
    local.chmod(0o600)


def edit(d, i, value, on=True):
    settings = dict(routes=[], visual=dict(key=SLOTS[i], sound=i == 3, on=on,
                                          values=[dict(index=0, millionths=value)]))
    if i == 3:
        settings["routes"] = [dict(target="fx.0", source="Level", amount=500000)]
    d.agent("scenes.setModulation", dict(scene=str(SCENE), layer=str(i + 1), modulation=settings), "edit")


def install_recalls(d):
    step = dict(kind="visual", scene=str(SCENE), layer="1", key=SLOTS[0], index=0, millionths=500000)
    d.agent("cuesheets.create", dict(list="91", name="Recall", cues=[
        dict(cue="1", name="Half", autoFollow=False, steps=[step])]), "edit")
    d.feed("shortcut", "add", "92", "Zero", "do", f"visual:{SCENE}:2:{SLOTS[1]}:0:0")


def check_recalls(previous, current):
    expected = copy.deepcopy(previous)
    for number, amount in (("1", 500000), ("2", 0)):
        row = next(r for r in expected if r["layer"] == number)
        row["modulation"]["visual"]["values"][0]["millionths"] = amount
    need(current == expected, "a recall missed its control or changed another setting")


def stats(d, check, why):
    end = time.monotonic() + 20
    while True:
        rows = {}
        for row in d.agent("stats.get", {})["rows"]:
            name = row["metric"]
            if name.startswith("show.visual_"):
                rows.setdefault(row.get("subject", ""), {})[name[12:]] = int(row["value"])
        if check(rows):
            return rows
        if time.monotonic() >= end:
            d.bad(f"{why} {rows}")
        time.sleep(0.15)


def center_rows(path):
    return read("ffmpeg", "-v", "error", "-i", path, "-vf",
                f"format=rgb24,crop={W}:1:0:{H//2}", "-fps_mode", "passthrough", "-f", "rawvideo", "-")


def check_pixels(out, first):
    raw = center_rows(whole_film(out / "visuals.mkv"))
    wav, = out.glob("*.wav")
    pcm = array.array("f", read("ffmpeg", "-v", "error", "-i", wav, "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"))
    judge(raw, pcm, first)


def judge(raw, pcm, first=0):
    stride = W * 3
    count, remainder = divmod(len(raw), stride)
    need(not remainder and count > 60, f"only {count} complete frames")

    readings = list(levels(pcm, count, FPS, first))

    def pixel(n, x):
        start = stride * n + 3 * x
        return tuple(raw[start:start + 3])

    def near(a, b):
        return all(abs(got - want) <= 2 for got, want in zip(a, b))

    white = (255, 255, 255)
    processed = [0] * 4
    active = quiet = after = resumed = 0
    for n in range(1, count):
        a, b, c, d, e = [pixel(n, x) for x in (40, 120, 190, 210, 280)]
        if near(a, (255, 255, 64)):
            processed[0] += 1
        if not near(b, white):
            clock = ((first + n - 1) * 31) % 256
            if near(b, (191, clock, 0)):
                resumed += 1
            else:
                need(not resumed and near(b, (128, clock, 0)), f"generator frame {n} saw {b}, wanted clock {clock}")
                processed[1] += 1
        if near(c, (255, 255, 191)) and near(d, (0, 0, 191)):
            processed[2] += 1
        elif processed[2]:
            need(near(c, white) and near(d, white), f"frame {n} invalid plain mixer picture {c}, {d}")
        if not resumed and near(a, (255, 255, 128)) and near(b, white):
            after += 1
        if abs(e[2] - 64) <= 2:
            rms = readings[n - 1]
            target = (255 * (0.2 + rms / 2), 255 * rms, 64)
            need(near(e, target), f"frame {n} saw {e}, wanted previous audio block {target}")
            quiet += rms == 0
            active += rms > 0.1
            processed[3] += 1
        elif processed[3]:
            need(near(e, white), f"frame {n} invalid plain shader picture {e}")
        if processed[0]:
            need(near(a, white) or near(a, (255, 255, 64)) or near(a, (255, 255, 128)),
                 f"frame {n} invalid filter picture {a}")
    print(f"{count} FFV1 frames, verified {processed} filtered/source/mixed/shader pictures, "
          f"{after} plain alongside the edited filter, {resumed} pictures after re-enable")
    need(min(processed) >= 25 and active >= 8 and quiet >= 8 and after >= 12 and resumed >= 12,
         "insufficient verified pictures")


def judge_roles(raw, first):
    width = W * 3
    count, remainder = divmod(len(raw), width)
    need(not remainder and count > 90, "short or partial switcher recording")
    sources, plain, faded, missed, mixed = 0, 0, 0, 0, []
    for n in range(count):
        left = raw[n * width + 120:n * width + 123]
        right = raw[n * width + 840:n * width + 843]
        if not sources and left == right and all(abs(c - 128) <= 2 for c in left):
            # The input's own grey, until the generator is warm.
            plain += 1
            continue
        if left[2] <= 2:
            if not mixed:
                # The mixer gets its first pictures in the transition. Until it is warm, the ordinary fade to black shows
                # the generator, one frame later than before.
                share, clocks = left[0] / 128, [((first + n - 1 - late) * 31) % 256 for late in (0, 1)]
                if not faded and abs(share - 1) <= 0.016 and abs(left[1] - clocks[0]) <= 2:
                    sources += 1
                else:
                    faded += 1
                    need(abs(share - 1 + faded / 90) <= 0.03 and min(abs(left[1] - share * c) for c in clocks) <= 3,
                         f"stale generator on frame {n}")
                need(left == right, f"two pictures before the mixer on frame {n}")
            elif max(left) > 2:
                missed += 1
            continue
        need(right[0] <= 2 and right[1] <= 2 and abs(right[2] - left[2]) <= 2,
             f"frame {n} did not mix both inputs")
        # A generator picture passes through two workers. Reject a repeated
        # result even if the two progress values were within one color code.
        if abs(left[0] - 128) <= 2:
            need(abs(left[1] - ((first + n - 2) * 31) % 256) <= 2, f"stale mixer input on frame {n}")
            mixed.append((n, left[2]))
    print(f"{plain} plain, {sources} generated, {faded} faded and {len(mixed)} mixed pictures")
    need(sources >= 25 and len(mixed) >= 25, f"source {sources}, mixed {len(mixed)}")
    if faded or missed:
        print(f"NOTE VJ-001, known: the first transition after a start began as an ordinary fade for {faded} pictures; {missed} later ones fell back to it")
    need(mixed[-1][1] >= 235, f"the mixer stopped at {mixed[-1][1]} of 255")
    start, blue = mixed[0]
    for n, value in mixed:
        need(abs(value - blue - (n - start) * 255 / 90) <= 3, f"wrong mixer progress at {n}")
    need(max(raw[-width:]) <= 2, "switcher did not finish on the black input")
    print(f"{sources} direct generator frames, {len(mixed)} mixed frames and a clean endpoint")


def exercise_roles(plan):
    video = ROOT / "transition.mkv"
    d = Daemon(plan, str(ROOT / "roles.freemix"), "--visual-plugins", str(ROOT / "roles.json"),
               "--record-program", str(video), "--record-codec", "ffv1", "--record-on-start")
    stats(d, lambda r: r.get("1.generator", {}).get("processed", 0) >= 40, "generator input is cold")
    first = recorder(d)
    d.agent("switcher.transition", {"effect": "fade", "frames": 90}, "switch")
    time.sleep(90 * 1001 / FPS + 0.2)
    stats(d, lambda r: r.get("2.mix", {}).get("processed", 0) >= 30, "switcher mixer never ran")
    until = time.monotonic() + 8
    while d.program() != 53:
        need(time.monotonic() < until, "transition did not complete")
        time.sleep(0.1)
    time.sleep(0.5)
    need(recorder(d) == first, "the switcher recording lost its origin")
    d.stop()
    judge_roles(center_rows(whole_film(video)), first)


def main():
    plan = Run(ROOT)
    show, grant = setup()
    out = ROOT / "record"
    out.mkdir()
    try:
        d = Daemon(plan, show)
        for i, value in enumerate((250000, 500000, 750000, 200000)):
            edit(d, i, value)
        saved = layers(d)
        install_recalls(d)
        need(layers(d) == saved, "creating a recall changed a control")
        stats(d, lambda rows: all(rows.get(k, {}).get("missing") == 1 for k in SLOTS), "missing selections were unnamed")
        d.stop()
        d = Daemon(plan, show, "--visual-plugins", grant, "--record-program", str(out / "visuals.mkv"),
                   "--record-codec", "ffv1", "--record-wav", "--record-on-start")
        need(layers(d) == saved, "controls changed on reopen")
        names = [f"{i + 1}.{key}" for i, key in enumerate(SLOTS)]
        rows = stats(d, lambda r: all(r.get(k, {}).get("processed", 0) >= 35 for k in names), "failed to warm up")
        need(all(rows[k]["delay"] == 1 and rows[k]["plain"] >= 5 for k in names), "bad latency or cold output")
        first = recorder(d)
        before = d.agent("show.get", {})["revision"]
        time.sleep(1.1)
        need(d.agent("show.get", {})["revision"] == before, "visuals journaled per-frame changes")
        d.feed("cue", "go", "91", "1", key="operator", ok=False)
        d.feed("shortcut", "run", "92", key="operator", ok=False)
        need(d.agent("show.get", {})["revision"] == before, "a press lent the editor's rights")
        d.feed("cue", "go", "91", "1", "--as-admin")
        d.feed("shortcut", "run", "92", "--as-admin")
        check_recalls(saved, layers(d))
        rows = stats(d, lambda r: r.get(names[1], {}).get("state") == 5, "faulty generator was not disabled")
        last = rows[names[0]]["processed"]
        rows = stats(d, lambda r: r[names[0]]["processed"] >= last + 20, "healthy filter stopped")
        stopped = rows[names[1]]["processed"]
        edit(d, 1, 750000, on=False)
        stats(d, lambda r: r[names[1]]["delay"] == 0, "off edit did not bypass disabled generator")
        edit(d, 1, 750000)
        stats(d, lambda r: r[names[1]]["processed"] >= stopped + 20, "re-enabled generator did not warm")
        need(recorder(d) == first, "the recording lost its origin")
        final = layers(d)
        d.stop()
        check_pixels(out, first)
        d = Daemon(plan, show)
        need(layers(d) == final, "a recalled control did not survive reopen")
        d.stop()
        exercise_roles(plan)
    finally:
        plan.close()


if __name__ == "__main__":
    main()
