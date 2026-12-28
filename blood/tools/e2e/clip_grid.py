"""Read back the grid movie, fader, holds and a timed single-frame jump on Program."""
import json
import socket
import time

from beat_launch import (
    Daemon, PERIOD, Plan, RECORDING, SHOW, clocks, judge, mark, nearest, prepare, recorder, until,
)
from hostile_wire import Control, version


def make_grid():
    prepare(clip_seconds=3)
    manifest = SHOW / "project.json"
    doc = json.loads(manifest.read_text())
    project = doc["project"]
    rows = {row["id"]["value"]: row for row in project["inputs"]}
    rows[4]["kind"] = "Color"
    # A deliberately closed reader exercises a missing movie at the last
    # layer. A second input shares the same immutable asset.
    offline = dict(rows[3], id={"value": 5}, name="Offline guest")
    project["inputs"].append(offline)
    strip = next(s for s in project["input_audio_strips"] if s["input"]["value"] == 3)
    project["input_audio_strips"].append(dict(strip, input=offline["id"]))
    project["input_lifecycle"] = [{"input": {"value": 5}, "lifecycle": {"closed": True}}]
    manifest.write_text(json.dumps(doc))


def grid(d):
    return clocks(d)["clip_grid"]


def movie_voice(reading):
    return next(v for v in reading["clip_grid"]["voices"] if v["layer"] == 1 and v["column"] == 2)


def hold(d, press, frame, ticks):
    d.feed("clock", "grid", "scrub", "1", str(press), str(frame), key="operator")
    start = clocks(d)
    end = until(lambda: clocks(d), lambda row: row["frame"] >= start["frame"] + ticks)
    for row in (start, end):
        v = movie_voice(row)
        assert v["held"] and v["press"] == press and v["frame"] == frame, row
    return start["frame"] + 1, end["frame"]


def jump(d, press):
    # The command receipt gives a revision, not a frame. Measure from
    # the authority's last frame BEFORE submitting, on the same open
    # connection. That is a conservative bound on frames since acceptance.
    link = Control(d.control, d.keys["operator"], role="Operator", client="Cli")
    try:
        link.s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        request = {"protocol": version(), "request_id": "grid-before-jump", "offset": 0}
        deadline = time.monotonic() + 5
        kind, before = link.ask("ClockDeskRequest", request, wait=5)
        while kind != "ClockDesk" and time.monotonic() < deadline:
            kind, before = link.answer(deadline - time.monotonic())
        assert kind == "ClockDesk" and before["request_id"] == request["request_id"], (kind, before)
        held = movie_voice(before)
        assert held["press"] == press and held["held"] and held["frame"] == 18, held
        seek = {"Seek": {"layer": 1, "press": press, "frame": 11, "hold": False}}
        payload = {"ProductionClock": {"operation": {"PlayGrid": {"action": seek}}}}
        deadline = time.monotonic() + 5
        kind, reply = link.command(payload, key="grid-single-frame-jump", revision=before["current_revision"], wait=5)
        while kind != "Other" and time.monotonic() < deadline:
            kind, reply = link.answer(deadline - time.monotonic())
        assert reply["kind"] == "command_result", reply
        accepted = reply["result"]["Accepted"]
        assert accepted["id"] == f"h{link.count}" and accepted["revision"] == before["current_revision"] + 1, reply
    finally:
        link.close()
    resumed = until(lambda: clocks(d), lambda row: not movie_voice(row)["held"] and movie_voice(row)["frame"] >= 13)
    moving = movie_voice(resumed)
    assert moving["press"] == press and resumed["revision"] == accepted["revision"], resumed
    # Unit play speed, no beat fit. The first displayed frame must be
    # the last green one, followed by yellow on the very next tick.
    return before["frame"], resumed["frame"] - (moving["frame"] - 11)


def verify_seek(rgb, first, green_hold, yellow_hold, jumped):
    def green(pixel):
        r, g, b = pixel
        return r < 60 and g > 190 and b < 60

    def yellow(pixel):
        r, g, b = pixel
        return r > 190 and g > 190 and b < 60

    for (start, stop), matches in ((green_hold, green), (yellow_hold, yellow)):
        assert first <= start <= stop < first + len(rgb)
        assert all(matches(rgb[n - first]) for n in range(start, stop + 1)), (start, stop)
    before, expected = jumped
    hits = [n for n in range(yellow_hold[1], first + len(rgb)) if green(rgb[n - first])]
    assert hits == [expected] and 1 <= expected - before <= 2, (hits, expected, before)
    assert yellow(rgb[expected - first - 1]) and yellow(rgb[expected - first + 1])
    print(f"PASS two held frames and single-frame jump at {expected}, {expected-before} ticks from pre-command clock")


def perform(d):
    time.sleep(.7)
    first = recorder(d)
    for command in (
        "output 4", "bind 1 1 1", "bind 3 1 2", "bind 1 2 3 trigger=once",
        "bind 1 3 2", "bind 4 3 5", "bind 1 8 2 trigger=hold", "mix 3 b normal",
    ):
        d.feed("clock", "grid", *command.split())
    settings = until(lambda: grid(d), lambda g: g["issues"] == [{"input": 5, "reason": "Closed"}], seconds=20)
    assert len(settings["grid"]["pads"]) == 6 and len(settings["grid"]["layers"]) == 4
    d.feed("clock", "grid", "pad", "1", "8", key="operator")
    old = grid(d)["voices"][0]["press"]
    d.cut(4)
    d.feed("clock", "tempo", "103.125", "beats=3", "bars=2")
    r = until(lambda: clocks(d), lambda m: m.get("tempo", {}).get("position", 0) > 0)
    zero = r["frame"] - nearest(PERIOD * r["tempo"]["position"] / 1_000_000)
    column = mark(d, zero, "Beat", {"Pad": {"column": 1, "layer": None}},
                  lambda: d.feed("clock", "beat", "arm", "beat", "column", "1"))
    voices = grid(d)["voices"]
    assert len(voices) == 2 and voices[0]["press"] == voices[1]["press"] != old, voices
    d.feed("clock", "grid", "release", str(old), ok=False)
    # The position is final by the next frame. Sample after the fader settles.
    samples = []
    for position in (255, 128, 0):
        d.feed("clock", "grid", "crossfade", str(position))
        time.sleep(.15)
        reading = clocks(d)
        assert reading["clip_grid"]["position"] == position
        samples.append(reading["frame"] - first)
    before = clocks(d)
    d.feed("clock", "grid", "column", "3", ok=False)
    failure = d.p.said[-1]
    after = clocks(d)
    assert "input 5" in failure and before["revision"] == after["revision"], (failure, after)
    assert [v["press"] for v in after["clip_grid"]["voices"]] == [v["press"] for v in voices]
    movie = mark(d, zero, "Bar", {"Pad": {"column": 2, "layer": 1}},
                 lambda: d.feed("clock", "beat", "arm", "bar", "pad", "1", "2"))
    time.sleep(.8)
    press = movie_voice(clocks(d))["press"]
    green_hold = hold(d, press, 0, 16)
    yellow_hold = hold(d, press, 18, 5)
    jumped = jump(d, press)
    time.sleep(.2)
    assert recorder(d) == first
    d.stop()
    rgb = judge(first, [("cue", column - first), ("clip", movie - first)])
    verify_seek(rgb, first, green_hold, yellow_hold, jumped)
    blue, purple, red = [rgb[i] for i in samples]
    assert blue[0] < 40 and blue[2] > 200 and red[0] > 200 and red[2] < 40, (blue, red)
    assert 100 <= purple[0] <= 155 and purple[1] < 40 and 100 <= purple[2] <= 155, purple
    held = rgb[samples[-1]:movie-first]
    assert len(held) >= 2 and all(r > 200 and b < 40 for r, _, b in held), held[:10]
    return settings["grid"]


if __name__ == "__main__":
    make_grid()
    plan = Plan()
    try:
        saved = perform(Daemon(plan, str(SHOW), "--record-program", str(RECORDING), "--record-on-start"))
        reopened = Daemon(plan, str(SHOW))
        observed = grid(reopened)
        assert observed["grid"] == saved and not observed["voices"] and observed["position"] == 0, observed
        reopened.stop()
        print("PASS closed final movie keeps both layers, A/B endpoints and midpoint, saved pads and idle reopen")
    finally:
        for station in plan.daemons:
            if station.child.poll() is None:
                station.child.kill()
                station.child.wait(10)
