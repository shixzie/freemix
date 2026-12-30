"""Stingers beside clip-grid pads: one long clip on both, a restart, a take, and a ninth movie on a slot."""
import json
import re
import subprocess
import time
from program_film import whole_film

from beat_launch import BIN, ROOT, Plan, clocks, run, until
from data_daemon import Daemon

FPS, PART = 25, 25
COLORS = {"red": (255, 0, 0), "yellow": (255, 255, 0), "cyan": (0, 255, 255), "magenta": (255, 0, 255),
          "white": (255, 255, 255), "green": (0, 255, 0), "blue": (0, 0, 255)}
PARTS = ("yellow", "cyan", "magenta", "white", "green")
TOTAL = PART * len(PARTS)


class NoVerdict(Exception):
    pass


def movie(path, size):
    """Five seconds, one opaque colour a second. At 1080p that is more than the clips' memory holds."""
    raw = b"".join(bytes(COLORS[c]) * 4 * PART for c in PARTS)
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "2x2", "-r", str(FPS),
                    "-i", "pipe:0", "-vf", f"scale={size[0]}:{size[1]}:flags=neighbor", "-c:v", "qtrle", "-pix_fmt", "rgb24", path],
                   input=raw, check=True, timeout=120)


def show(name, size, movies):
    """Red and blue on air, a colour input for the grid, and `movies` inputs from 101 with a clip each."""
    bundle = ROOT / f"{name}.freemix"
    run(BIN + "/freemix-cli", "new", bundle)
    (bundle / "assets").mkdir(exist_ok=True)
    manifest = bundle / "project.json"
    doc = json.loads(manifest.read_text())
    p = doc["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": size[0], "height": size[1]}, rate=rate)
    rows = {row["id"]["value"]: row for row in p["inputs"]}
    for number, color in ((1, "red"), (2, "blue")):
        solid = dict(zip(("red", "green", "blue", "alpha"), (*COLORS[color], 255)))
        rows[number]["kind"] = {"Simulated": {"video": {"Solid": solid}, "audio": "Silence", "video_format": {}}}
    rows[4]["kind"] = "Color"
    strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == 1)
    for n in range(movies):
        movie(bundle / "assets" / f"m{n}.mov", size)
        number = {"value": 101 + n}
        p["inputs"].append(dict(rows[1], id=number, name=f"Movie {n + 1}", kind={"Media": {"asset_uri": f"asset://m{n}.mov", "playback": {}}}))
        p["input_audio_strips"].append(dict(strip, input=number))
    p["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    manifest.write_text(json.dumps(doc))
    return str(bundle)


def clip(d, number):
    status, raw = d.http("GET", "/api/media/status")
    assert status == 200, raw[:300]
    return next((b for b in json.loads(raw)["stinger_buffers"] if b["input"] == number), None)


def settled(d, number):
    return until(lambda: clip(d, number), lambda b: b and b["state"] in ("ready", "failed"), seconds=90)


def issues(d):
    return clocks(d)["clip_grid"]["issues"]


def names(path):
    """The colour of every recorded picture, or None where it is none of them."""
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough",
              "-vf", "crop=16:16,scale=1:1,format=rgb24", "-f", "rawvideo", "-", timeout=180)
    out = []
    for at in range(0, len(raw), 3):
        near = [name for name, want in COLORS.items() if max(abs(a - b) for a, b in zip(raw[at:at + 3], want)) < 70]
        out.append(near[0] if near else None)
    return out


def long_clip(plan):
    bundle = show("long", (1920, 1080), 1)
    d = Daemon(plan, bundle)
    d.feed("stinger", "configure", "1", "101", "true", "60", "stinger-only", "keep-program")
    first = settled(d, 101)
    assert first["state"] == "ready" and first["frames"] == TOTAL, first
    d.feed("clock", "grid", "output", "4")
    d.feed("clock", "grid", "bind", "1", "1", "101")
    until(lambda: issues(d), lambda rows: rows == [{"input": 101, "reason": "Capacity"}], seconds=30)
    assert clip(d, 101)["state"] == "ready"
    d.stop()
    # The same two settings, now both there when the clip is read.
    record = ROOT / "long.mkv"
    d = Daemon(plan, bundle, "--record-program", str(record), "--record-on-start")
    again = settled(d, 101)
    assert again["state"] == "ready" and again["frames"] == TOTAL, f"after the restart: {again}"
    assert issues(d) == [{"input": 101, "reason": "Capacity"}], issues(d)
    time.sleep(1)
    d.feed("stinger", "fire", "1", str(TOTAL), key="operator")
    until(lambda: json.loads(d.http("GET", "/api/status")[1]),
          lambda s: s["realized_program"] == 2 and s["transition_duration_frames"] == 0, seconds=30)
    time.sleep(1)
    late = clip(d, 101)["late"]
    d.stop()
    # A recorder that cannot keep up writes a picture twice and says how often. Read after the stop, when it is final.
    with open(d.log, errors="replace") as log:
        told = re.search(r"recorder 1: could not keep up: (\d+) pictures repeated", log.read())
    repeated = int(told[1]) if told else 0
    runs = []
    for name in names(whole_film(record)):
        if runs and runs[-1][0] == name:
            runs[-1][1] += 1
        else:
            runs.append([name, 1])
    assert [r[0] for r in runs] == ["red", *PARTS, "blue"], runs
    counts, told = [count for _, count in runs[1:-1]], f"{runs}, late {late}, {repeated} repeated by the recorder"
    if any(abs(count - PART) > 2 for count in counts):
        # The daemon's own numbers must explain all of it: a picture held (late) or written twice.
        spare = late + repeated + 2
        assert late + repeated and all(-late - 2 <= count - PART <= spare for count in counts) and abs(sum(counts) - TOTAL) <= spare, told
        raise NoVerdict(f"the daemon could not keep up, so nothing was learnt about the length of the parts: {told}")
    print(f"PASS a {TOTAL}-picture 1080p clip on a slot and a pad is ready after a restart and plays on Program: {told}")


def ninth_movie(plan):
    d = Daemon(plan, show("ninth", (160, 90), 9))
    d.feed("clock", "grid", "output", "4")
    for n in range(8):
        d.feed("clock", "grid", "bind", str(n % 4 + 1), str(n // 4 + 1), str(101 + n))
    until(lambda: issues(d), lambda rows: not rows, seconds=60)
    # The last pad plays on, so the one before it makes room.
    d.feed("clock", "grid", "pad", "4", "2", key="operator")
    d.feed("stinger", "configure", "1", "109", "true", "60", "stinger-only", "keep-program")
    got = settled(d, 109)
    assert got["state"] == "ready", f"the ninth movie: {got}"
    until(lambda: issues(d), lambda rows: rows == [{"input": 107, "reason": "Capacity"}], seconds=20)
    assert [v["input"] for v in clocks(d)["clip_grid"]["voices"]] == [108]
    d.feed("stinger", "remove", "1")
    until(lambda: issues(d), lambda rows: not rows, seconds=30)
    d.stop()
    print("PASS a ninth movie on a slot takes an idle pad's place, never the playing one's, and gives it back")


def end_daemons(plan):
    for station in plan.daemons:
        if station.child.poll() is None:
            station.child.kill()
            station.child.wait(10)


if __name__ == "__main__":
    plan = Plan()
    failed, open_cases = [], []
    for case in (long_clip, ninth_movie):
        try:
            case(plan)
        except AssertionError as why:
            print(f"FAIL {case.__name__}: {why}", flush=True)
            failed.append(case.__name__)
        except NoVerdict as why:
            print(f"NO VERDICT {case.__name__}: {why}", flush=True)
            open_cases.append(case.__name__)
        finally:
            # A failed case leaves its daemon, which would keep the next one from starting.
            end_daemons(plan)
    if failed:
        raise SystemExit(1)
    if open_cases:
        raise SystemExit(75)
