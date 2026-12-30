"""Measure the two halves of a precomposed scene against its actual recorded audio."""
import array
import copy
import json
import math
import os
from pathlib import Path
import time
import wave
from program_film import whole_film

from data_daemon import BIN, Daemon, Run, need, read, recorder

ROOT = Path(os.environ["FM_WORK"]).resolve()
W, H = 320, 180
SCENE = 45
BASE = [16, 32]
RATE = 48_000
BRIGHTNESS = "effect.0.brightness_contrast.0"


def fixture(root, rate, patch=False):
    show = root / "motion.freemix"
    read(BIN + "/freemix-cli", "new", show)
    assets = show / "assets"
    assets.mkdir(exist_ok=True)
    card = "color=c=white:s=32x32"
    if patch:
        card += ",drawbox=x=0:y=0:w=14:h=32:color=black:t=fill"
    read("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", card, "-frames:v", "1", assets / "white.png")
    # Quiet plateaux, impulses and alternating levels with edges away from frame boundaries.
    cycle = array.array("h")
    for i in range(RATE):
        x = 14000 if 4000 <= i < 11601 else 8000 if 25200 <= i < 38001 else 0
        cycle.extend([x, -24000 if i == 19200 else -x])
    with wave.open(str(assets / "pilot.wav"), "wb") as f:
        f.setparams((2, 2, RATE, 0, "NONE", ""))
        f.writeframes(cycle.tobytes() * 45)
    path = show / "project.json"
    doc = json.loads(path.read_text())
    p = doc["project"]
    fps = dict(num=rate, den=1001)
    p["settings"]["frame_rate"] = fps
    p["settings"]["video"].update(dims=dict(width=W, height=H), rate=fps)
    p["main_mix"].update(desired_program=dict(value=50), desired_preview=dict(value=1))
    p["automix"].update(enabled=False)
    row, strip = p["inputs"][0], p["input_audio_strips"][0]
    for n, kind in [(50, dict(Scene=dict(scene_id=dict(value=SCENE), audio_source=None))),
                    (51, dict(Media=dict(asset_uri="asset://pilot.wav"))),
                    (52, dict(Image=dict(config=dict(asset_uri="asset://white.png"))))]:
        p["inputs"].append(dict(copy.deepcopy(row), id=dict(value=n), name=f"Test {n}", kind=kind))
        bus = dict(copy.deepcopy(strip), input=dict(value=n))
        bus["state"].update(follow_video=False, muted=n != 51)
        bus["state"]["sends"]["master"] = True
        p["input_audio_strips"].append(bus)
    layers = [dict(id=dict(value=i + 1), name=f"Half {i}", source=dict(Input=dict(id=dict(value=52))),
                   enabled=True, geometry=dict(translation_x=i * W // 2, width=W // 2, height=H),
                   opacity=v, z_order=i) for i, v in enumerate(BASE)]
    if patch:
        layers[0]["effects"] = [dict(name="brightness_contrast", parameters=[0, 0])]
    p["scenes"].append(dict(id=dict(value=SCENE), name="Meter", layers=layers,
                            background=dict(red=0, green=0, blue=0, alpha=255)))
    p["scene_flatten"] = [dict(scene=dict(value=SCENE), mode="Precompose")]
    path.write_text(json.dumps(doc))
    return str(show)


def layers(d):
    return d.agent("scenes.layers", {"scene": str(SCENE)})["layers"]


def edit(d, tap, patch=False):
    for n in (1, 2):
        target = dict(scene=str(SCENE), layer=str(n))
        if tap is None:
            d.agent("scenes.clearLayer", dict(target, property="modulation"), "edit")
        else:
            settings = dict(routes=[dict(source="Level", target="opacity")], audio=dict(tap=tap))
            if patch and n == 1:
                settings["routes"].append(dict(source="Level", target=BRIGHTNESS, amount=500_000))
            d.agent("scenes.setModulation", dict(target, modulation=settings), "edit")


def metrics(d, active):
    deadline = time.monotonic() + 10
    while True:
        rows = {r["metric"]: r.get("value") for r in d.agent("stats.get", {})["rows"]}
        if not active and "show.modulations" not in rows:
            return rows
        if active and rows.get("show.signal_reads", 0) > 20:
            need(rows["show.modulations"] == active and rows["show.signal_taps"] == 1, "wrong route or meter count")
            need(rows["show.modulation_faults"] == 0, "analyzer failure")
            return rows
        need(time.monotonic() < deadline, f"motion stats did not settle: {rows.get('show.modulations')}")
        time.sleep(0.15)


def levels(pcm, count, rate, first):
    # Recorder offsets can be nonzero after project recovery. Keep fractional
    # sample boundaries on the show's clock rather than resetting at the file.
    origin = first * RATE * 1001 // rate
    start = lambda index: (first + index) * RATE * 1001 // rate - origin
    need(len(pcm) % 2 == 0 and abs(len(pcm) // 2 - start(count)) <= 1,
         f"audio extent {len(pcm)//2} vs {start(count)}")
    for i in range(count):
        block = pcm[2 * start(i):2 * start(i + 1)]
        yield math.sqrt(sum(x * x for x in block) / len(block))


def compare(out, rate, first, project_bus):
    video = whole_film(out / "meter.mkv")
    wav, = out.glob("*.wav")
    pcm = array.array("f", read("ffmpeg", "-v", "error", "-i", wav, "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"))
    # The square image is fitted inside each half. Sample the two
    # centres, clear of the black pillars and the resampling edges.
    frames = read("ffmpeg", "-v", "error", "-i", video, "-vf", f"format=rgb24,crop={W}:1:0:{H//2}", "-fps_mode", "passthrough", "-f", "rawvideo", "-")
    return judge(frames, pcm, rate, first, project_bus)


def judge(frames, pcm, rate, first, project_bus):
    gain = 2 if project_bus else 1
    stride = W * 3
    count = len(frames) // stride
    need(count > rate // 250 and len(frames) == count * stride, f"too few frames: {count}")
    errors = []
    values = []
    for i, level in enumerate(levels(pcm, count, rate, first)):
        delta = int(level * gain * 255 + 0.5)
        values.append(delta)
        expected = [min(255, v + delta) for v in BASE]
        got = [frames[stride * i + 3 * x] for x in (W // 4, W * 3 // 4)]
        if project_bus:
            # Brightness adds a code value before opacity. The white centres
            # stay saturated. Only the left layer should lift its black patch.
            brightness = min(100, int(level * gain * 100 + 0.5))
            expected.extend([(brightness * expected[0] + 127) // 255, 0])
            got.extend(frames[stride * i + 3 * (x - 25)] for x in (W // 4, W * 3 // 4))
        if any(abs(a - b) > 1 for a, b in zip(expected, got)):
            errors.append((i, expected, got))
    need(max(values) > 45 and min(values) == 0, f"missing sound or silence: {min(values)}..{max(values)}")
    need(not errors, f"{len(errors)}/{count} mismatches (frame, expected, pixels) {errors[:6]}")
    return count


def exercise(rate, tap, project_bus=False):
    root = ROOT / ("project_bus" if project_bus else str(rate))
    out = root / "out"
    out.mkdir(parents=True)
    plan = Run(root)
    try:
        show = fixture(root, rate, patch=project_bus)
        active = 3 if project_bus else 2
        if project_bus:
            # Two independent unity paths meet on an otherwise unused bus.
            # A mistaken Master tap would read exactly half its signal.
            path = Path(show) / "project.json"
            doc = json.loads(path.read_text())
            doc["project"]["audio_buses"].extend(
                dict(id=dict(value=i), name=f"Bus {i}", sends=[] if i == 103 else [dict(destination=dict(value=103))])
                for i in (101, 102, 103))
            path.write_text(json.dumps(doc))
        d = Daemon(plan, show)
        edit(d, tap, patch=project_bus)
        before = layers(d)
        need([l["opacity"] for l in before] == BASE, "an edit wrote through to the base")
        need(all(l["modulation"]["audio"]["tap"] == tap for l in before), "wrong meter on readback")
        if project_bus:
            need(before[0]["effects"] == [dict(name="brightness_contrast", parameters=[0, 0])], "brightness changed the base")
            need(before[0]["modulation"]["routes"][1]["target"] == BRIGHTNESS, "wrong effect slot")
        d.stop()
        d = Daemon(plan, show, "--record-program", str(out / "meter.mkv"), "--record-codec", "ffv1",
                   "--record-wav", "--record-on-start")
        need(layers(d) == before, "saved routes changed on restart")
        metrics(d, active)
        first = recorder(d)
        rev = d.agent("show.get", {})["revision"]
        time.sleep(5)
        rows = metrics(d, active)
        need(d.agent("show.get", {})["revision"] == rev, "the audio clock changed the revision")
        need(layers(d) == before, "a sample changed the layer")
        need(recorder(d) == first, "the recording lost its origin")
        d.stop()
        count = compare(out, rate, first, project_bus)
        d = Daemon(plan, show)
        edit(d, None)
        after = layers(d)
        need([l["opacity"] for l in after] == BASE and all("modulation" not in l for l in after), "failed to restore the base")
        need(after == [{k: v for k, v in row.items() if k != "modulation"} for row in before], "clear changed the layer")
        metrics(d, 0)
        d.stop()
        print(f"PASS {rate}/1001 {tap}, {count} FFV1 frames against stereo audio, two layers, "
              f"{active} routes, one meter, last published cost {rows['show.modulation_us']} us, stable revision", flush=True)
    finally:
        plan.close()


if __name__ == "__main__":
    exercise(30000, "Program")
    exercise(60000, dict(Strip=dict(input=51)))
    exercise(30000, dict(Bus=dict(bus=103)), project_bus=True)
