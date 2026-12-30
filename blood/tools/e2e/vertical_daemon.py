"""Judge the crop and clockwise turn in a portrait recording with a clean and a guided display.

The quick check also edits the project's guides while it records. The guide PNG
and the guided display must follow, and nothing else may."""
from fractions import Fraction
import hashlib
import http.client
import json
import os
from pathlib import Path
import struct
import subprocess
import time
from program_film import whole_film

from data_daemon import BIN, Daemon, Run, need, read

W, H = 1080, 1920
A, B, C, D = bytes.fromhex("cc1020"), bytes.fromhex("1070cd"), bytes.fromhex("157240"), bytes.fromhex("e08c22")


def chart(path):
    # The magenta waste must vanish. The unequal blocks distinguish a turn
    # from either reflection, and locate both crop boundaries to the pixel.
    waste = b"\xff\0\xff"
    edge = waste * 60
    margin = waste * (W * 690)
    top = edge + A * 320 + B * 640 + edge
    bottom = edge + C * 320 + D * 640 + edge
    subprocess.run(["ffmpeg", "-v", "error", "-f", "rawvideo", "-s:v", f"{W}x{H}", "-pix_fmt", "rgb24",
                    "-i", "pipe:0", "-frames:v", "1", "-threads", "1", path],
                   input=margin + top * 180 + bottom * 360 + margin, timeout=20, check=True)


def fixture(root, rate):
    show = root / "portrait.freemix"
    read(BIN + "/freemix-cli", "new", show, "--video", f"{W}x{H}@{rate.numerator}/{rate.denominator}")
    (show / "assets").mkdir(exist_ok=True)
    chart(show / "assets" / "chart.png")
    path = show / "project.json"
    doc = json.loads(path.read_text())
    p = doc["project"]
    fps = dict(num=rate.numerator, den=rate.denominator)
    video = p["settings"]["video"]
    need(video["dims"] == dict(width=W, height=H) and video["rate"] == p["settings"]["frame_rate"] == fps,
         f"wrong starter size or clock {p['settings']}")
    p["main_mix"].update(desired_program=dict(value=50), desired_preview=dict(value=1))
    for n, kind in [(50, dict(Scene=dict(scene_id=dict(value=45), audio_source=None))),
                    (52, dict(Image=dict(config=dict(asset_uri="asset://chart.png"))))]:
        p["inputs"].append(dict(p["inputs"][0], id=dict(value=n), name=f"Chart {n}", kind=kind))
        strip = p["input_audio_strips"][0]
        p["input_audio_strips"].append(dict(strip, input=dict(value=n), state=dict(strip["state"], muted=True, follow_video=False)))
    turn = dict(id=dict(value=1), name="Turn", source=dict(Input=dict(id=dict(value=52))), enabled=True,
                geometry=dict(width=H, height=W, rotation="Deg90"), crop=dict(x=60, y=690, width=960, height=540),
                opacity=255, z_order=0)
    p["scenes"].append(dict(id=dict(value=45), name="Portrait", layers=[turn],
                            background=dict(red=0, green=0, blue=0, alpha=255)))
    p["scene_flatten"] = [dict(scene=dict(value=45), mode="Precompose")]
    p["safe_area_guides"] = dict(title=True, action=True, custom=[dict(x=0, y=0, width=1000, height=1000)])
    p["display_outputs"] = [
        dict(slot=1, config=dict(display={"Id": {"id": "clean"}}, source="Program")),
        dict(slot=2, config=dict(display={"Id": {"id": "marked"}}, source="Program", show_guides=True)),
    ]
    path.write_text(json.dumps(doc))
    screens = root / "screens.tsv"
    screens.write_text(f"id=clean\tmode={W}x{H}@60\nid=marked\tmode={W}x{H}@60\tx={W}\n")
    return str(show), str(screens)


def displays(d, corner=C, center=D, marks=(("corner_rgb", 0xffff00),)):
    deadline = time.monotonic() + 10
    clean = dict(width=W, height=H, corner_rgb=int.from_bytes(corner, "big"), center_rgb=int.from_bytes(center, "big"))
    while True:
        code, data = d.http("GET", "/api/media/status", key="viewer")
        need(code == 200, f"media status {code}")
        rows = json.loads(data)["displays"]
        shown = {r["slot"]: r.get("sample") for r in rows if r["health"] == "Live" and r["frames"] > 0}
        if shown == {1: clean, 2: dict(clean, **dict(marks))}:
            return {r["slot"]: r["frames"] for r in rows}
        need(time.monotonic() < deadline, f"wrong display samples {shown}, expected clean {clean} and marks {marks}")
        time.sleep(0.1)


def reference_edits(plan, show, screens):
    d = Daemon(plan, show, "--diagnostic-display-inventory", screens, pin_cores=None)
    scene = dict(scene="45")
    displays(d)
    # Fit shrinks the chart into 720x1280 at (0,320). Fill clips it at
    # (-270,0). Both move the centre across the unequal blocks from D to B.
    for fit, corner in [("Fit", bytes(3)), ("Fill", C)]:
        settings = dict(width=1620, height=1920, fit=fit)
        d.agent("scenes.setReference", dict(scene, **settings), "edit")
        got = d.agent("scenes.layers", scene).get("reference", "missing")
        need(got == settings, f"{fit} on readback: reference is {got!r}, not {settings}")
        displays(d, corner, B)
    d.agent("scenes.clearReference", scene, "edit")
    # The tool's schema promises the field: null is a scene without a reference size.
    left = d.agent("scenes.layers", scene).get("reference", "missing")
    need(left is None, f"clearReference did not restore absolute pixels: reference is {left!r}, not null")
    displays(d)
    d.stop()
    print("PASS Fit, Fill and clearReference on clean and guided displays", flush=True)


def monitor(d, name):
    code, body = d.http("GET", "/api/monitor/" + name, key="viewer")
    need(code == 200 and struct.unpack(">II", body[16:24]) == (180, 320), f"portrait {name} PNG ({code})")
    return subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-pix_fmt", "rgba", "-f", "rawvideo", "-"],
                          input=body, stdout=subprocess.PIPE, timeout=10, check=True).stdout


# Inclusive edges of 93% and 90%, and of the saved upper-left 10% box.
ACTION, TITLE, CORNER = (6, 11, 172, 307), (9, 16, 170, 303), (0, 0, 17, 31)
SAVED = ("action title box:0,0,10,10", (ACTION, TITLE, CORNER))


def operator(d, guides=SAVED):
    w, h = 180, 320
    program = monitor(d, "program")
    for x, y, expected in [(20, 40, C), (160, 40, A), (20, 280, D), (160, 280, B)]:
        i = (y * w + x) * 4
        need(program[i:i+3] == expected, f"operator program at {(x,y)}: {program[i:i+3].hex()}")
    words, outlines = guides
    mask = bytearray(w * h * 4)
    for left, top, right, bottom in outlines:
        for y in range(top, bottom + 1):
            for x in (range(left, right + 1) if y in (top, bottom) else (left, right)):
                i = (y * w + x) * 4
                mask[i:i+4] = b"\xff\xff\0\xff"
    need(monitor(d, "guides") == mask, f"incorrect operator guide pixels for {words}")
    # The answer and the status name the selection, so a monitor can compare.
    link = http.client.HTTPConnection("127.0.0.1", d.port, timeout=10)
    try:
        link.request("GET", "/api/monitor/guides", headers={"Authorization": "Bearer " + d.keys["viewer"]})
        answer = link.getresponse()
        answer.read()
        need(answer.getheader("X-FreeMix-Guides") == words, f"the layer names {answer.getheader('X-FreeMix-Guides')!r}, not {words!r}")
    finally:
        link.close()
    code, raw = d.http("GET", "/api/status", key="viewer")
    need(code == 200, f"status {code}")
    told = json.loads(raw)["project_guides"]
    need(told["title"] == ("title" in words) and told["action"] and len(told["custom"]) == 1, f"the status tells {told} for {words}")
    need(" ".join(d.agent("outputs.routes", {})["guides"]) == words, f"outputs.routes does not tell {words}")


def live_guides(d):
    # The new box starts in the exact centre of the picture. The old one leaves
    # the corner, so both changes show in the two samples of the guided display.
    words = ["action", "box:50,50,25,25"]
    d.agent("outputs.setGuides", dict(guides=words), "edit")
    displays(d, marks=(("center_rgb", 0xffff00),))
    operator(d, (" ".join(words), (ACTION, (90, 160, 134, 239))))
    # One without any, by the command line.
    d.feed("guides", "set", "none")
    displays(d, marks=())
    need(not any(monitor(d, "guides")), "an empty selection still draws")
    for _ in range(2):
        d.agent("history.undo", dict(edit=str(d.agent("show.get", {})["nextUndo"])), "history")
    displays(d)
    operator(d)


def clean_frames(path, expected):
    """Every frame from the first good one to the last but one is the exact clean picture."""
    text = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-pix_fmt", "rgb24", "-f", "framemd5", "-"],
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, timeout=80, check=True).stdout.decode()
    sums = [line.rsplit(",", 1)[1].strip() for line in text.splitlines() if line and not line.startswith("#")]
    good = hashlib.md5(expected).hexdigest()
    need(good in sums, f"no clean frame among {len(sums)}")
    kept = sums[sums.index(good):-1]
    bad = [i for i, s in enumerate(kept) if s != good]
    need(not bad, f"{len(bad)} of {len(kept)} recorded frames are not clean, the first at {bad[:1]}")
    return len(kept)


def counters(d, rate):
    rows = {r["metric"]: r.get("value") for r in d.agent("stats.get", {})["rows"]}
    need(abs(rows["show.budget"] - 1_000_000 / rate) < 1, f"wrong frame budget for {rate}: {rows['show.budget']} us")
    return rows["show.skipped"], rows["show.late"]


def recording(path, rate, seconds, edited=0.0):
    report = json.loads(read("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries",
                             "stream=codec_name,width,height,pix_fmt,avg_frame_rate:packet=pts_time", "-of", "json", path))
    video, = report["streams"]
    fps = Fraction(video.pop("avg_frame_rate"))
    # Matroska stores DefaultDuration as integer nanoseconds. Some versions
    # of ffprobe report 19001/317 for a 60000/1001 recording.
    need(abs(1_000_000_000 / fps - 1_000_000_000 / rate) < 1, f"wrong frame rate {fps} for {rate}")
    need(video == dict(codec_name="ffv1", width=W, height=H, pix_fmt="bgr0"), f"{video} at {fps}")
    pts = [float(p["pts_time"]) for p in report["packets"]]
    need(len(pts) >= int(rate * seconds), f"only {len(pts)} frames")
    # Matroska timestamps are quantized in milliseconds. Check every step
    # against the rational timeline, including the fractional-rate carry.
    for n, stamp in enumerate(pts):
        need(abs(stamp - pts[0] - n / float(rate)) <= 0.001001, f"bad timestamp at frame {n}: {stamp}")
    expected = (C * 720 + A * 360) * 640 + (D * 720 + B * 360) * 1280
    for t in (pts[-1] / 2, pts[-2]):
        picture = read("ffmpeg", "-v", "error", "-ss", str(t), "-i", path, "-frames:v", "1", "-pix_fmt", "rgb24", "-f", "rawvideo", "-")
        need(len(picture) == len(expected), f"missing picture at {t}")
        if picture != expected:
            i = next(k for k in range(0, len(expected), 3) if picture[k:k+3] != expected[k:k+3])
            raise RuntimeError(f"recording at {t}s ({i//3%W},{i//3//W}): {picture[i:i+3].hex()} vs {expected[i:i+3].hex()}")
    if edited:
        # As long as the guides were being changed, and more.
        count = clean_frames(path, expected)
        need(count >= int(rate * (seconds + edited)), f"only {count} clean frames for {seconds}s and {edited:.1f}s of edits")
    return len(pts)


def exercise(fps, cert):
    rate = Fraction(fps)
    root = Path(os.environ["FM_WORK"]).resolve() / str(rate.numerator)
    root.mkdir()
    show, screens = fixture(root, rate)
    out = root / "portrait.mkv"
    plan = Run(root)
    seconds = 600 if cert else 2
    try:
        if not cert:
            reference_edits(plan, show, screens)
        d = Daemon(plan, show, "--record-program", str(out), "--record-codec", "ffv1", "--record-on-start",
                   "--diagnostic-display-inventory", screens, pin_cores=None)
        first = displays(d)
        operator(d)
        edited = 0.0
        if not cert:
            began = time.monotonic()
            live_guides(d)
            edited = time.monotonic() - began
        skipped, late = counters(d, rate)
        time.sleep(seconds)
        after, now = counters(d, rate)
        last = displays(d)
        need(all(last[s] > first[s] for s in (1, 2)), f"stalled displays {first} → {last}")
        d.stop()
        count = recording(whole_film(out), rate, seconds, edited)
        result = f"{W}x{H} {fps}, {count} FFV1 frames, measurement {seconds}s, {after-skipped} skipped, {now-late} late"
        need(not cert or after == skipped, result)
        print("PASS crop, turn, monitor guides and clean recording:", result, flush=True)
        if not cert:
            print(f"PASS guides edited for {edited:.1f}s: layer, guided display and undo follow, the clean display and every recorded frame do not", flush=True)
    finally:
        plan.close()


if __name__ == "__main__":
    duration = os.environ.get("FM_VERTICAL_CERT", "0")
    need(duration in ("0", "1"), "FM_VERTICAL_CERT must be 0 or 1")
    rates = ("60/1", "60000/1001")
    chosen = os.environ.get("FM_VERTICAL_RATE")
    need(chosen is None or chosen in rates, f"choose one of {rates}")
    for fps in ([chosen] if chosen is not None else rates[:1] if duration == "1" else rates):
        exercise(fps, duration == "1")
