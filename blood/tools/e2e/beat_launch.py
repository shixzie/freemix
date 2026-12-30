"""Judge a quantized launch on the actual frames of a program recording, on the
Program that a connected client shows after it, and on what a crash leaves."""
from fractions import Fraction
import json
import os
from pathlib import Path
import re
import secrets
import signal
import socket
import subprocess
import sys
import threading
import time
from program_film import whole_film

from data_daemon import BIN, Daemon
from real_time import CannotJudge, in_time, kept, readings, told, zero_time

ROOT = Path(os.environ["FM_WORK"]).resolve()
SHOW = ROOT / "beats.freemix"
RECORDING = ROOT / "program.mkv"
FPS = Fraction(os.environ.get("BEAT_FPS", "30"))
BPM = 103_125
PERIOD = FPS * 60_000 / BPM
DURATION = int(os.environ.get("BEAT_PROOF_SECONDS", "0"))
DISSOLVE = 12
INTERVAL = {"Beat": 1, "Bar": 3, "Phrase": 6}
assert FPS in (30, Fraction(30_000, 1001), 60, Fraction(60_000, 1001))
assert 0 <= DURATION <= 3600


class Plan:
    RUN = str(ROOT)
    keys = {role: secrets.token_hex(32) for role in ("operator", "viewer", "admin")}
    daemons, said = [], []

    def fail(self, reason):
        raise AssertionError(reason)


def run(*words, timeout=30):
    return subprocess.run(words, stdin=subprocess.DEVNULL, check=True, capture_output=True, timeout=timeout).stdout


class Client:
    """A control session that takes one snapshot and then only events, as Studio does."""

    def __init__(self, d):
        text = Path("pkgs/protocol/version.blood").read_text()
        version = {k: int(re.search(f"PROTOCOL_{k.upper()}: u16 = (\\d+)", text).group(1)) for k in ("major", "minor")}
        self.program = self.revision = self.fault = None
        self.closing = False
        self.link = socket.create_connection(("127.0.0.1", d.control), 10)
        self.link.settimeout(None)
        self.lines = self.link.makefile("rw", encoding="utf-8", newline="\n")
        hello = {"protocol": version, "build": "e2e", "client_type": "Cli", "desired_role": "Viewer", "resume_cursor": None}
        self.lines.write("Bearer " + d.keys["viewer"] + "\n")
        self.send("Handshake", hello)
        threading.Thread(target=self.follow, daemon=True).start()
        until(lambda: self.program, lambda program: program is not None or self.fault, 10)
        self.shown()

    def __enter__(self):
        return self

    def send(self, kind, body):
        self.lines.write(json.dumps({"Client": {"0": {kind: {"0": body}}}}, separators=(",", ":")) + "\n")
        self.lines.flush()

    def __exit__(self, *_):
        self.closing = True
        try:
            self.link.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self.link.close()

    def follow(self):
        try:
            for line in self.lines:
                message = json.loads(line).get("Server", {}).get("0", {})
                if "Error" in message:
                    raise AssertionError(line[:400])
                if "Heartbeat" in message:
                    beat = message["Heartbeat"]["0"]
                    self.send("HeartbeatAcknowledgement", {"server": beat["server"], "heartbeat_sequence": beat["sequence"],
                                                           "received_at_ms": time.monotonic_ns() // 1_000_000})
                if "Snapshot" in message:
                    assert self.program is None, "a second snapshot would hide a missing event"
                    self.take(message["Snapshot"]["0"]["revision"], message["Snapshot"]["0"]["desired_program"])
                if "DurableGap" in message:
                    # The copy is void: a client must take a new snapshot. That would show the right
                    # Program without the event that this client is here to see, so it ends instead.
                    gap = message["DurableGap"]["0"]
                    raise AssertionError("the daemon no longer has the events after revision %d (from %d, now %d), so this run cannot judge a client"
                                         % (gap["requested_after_revision"], gap["available_from_revision"], gap["current_revision"]))
                if "DurableEventBatch" in message:
                    batch = message["DurableEventBatch"]["0"]
                    now = batch["cursor"]["revision"]
                    if now <= self.revision:
                        continue
                    assert now == self.revision + 1, f"after revision {self.revision} the daemon sent {now}"
                    program = self.program
                    for event in batch["events"]:
                        if event["event_type"] in ("desired_switcher", "playlist_changed"):
                            (body,) = json.loads(event["payload"]).values()
                            program = body["program"]
                    self.take(batch["cursor"]["revision"], program)
            raise AssertionError("the daemon closed the client's link")
        except Exception as why:  # whatever it is, `agrees` must not mistake it for an old Program
            if not self.closing:
                self.fault = repr(why)

    def take(self, revision, program):
        assert isinstance(program, int), program
        self.revision, self.program = revision, program

    def shown(self):
        """The Program of this client's copy. A client that failed has none."""
        if self.fault:
            raise RuntimeError(f"the script's own client failed, which says nothing about the launch: {self.fault}")
        return self.program

    def agrees(self, d, what, seconds=3):
        """The daemon's own answer comes from the show, this client's from events."""
        def both():
            return {"client": self.shown(), "daemon": d.program(), "at revision": self.revision}
        try:
            row = until(both, lambda row: row["client"] == row["daemon"], seconds)
        except AssertionError as why:
            raise AssertionError(f"after {what} a connected client shows another Program: {why}") from None
        return row["daemon"]


def prepare(clip_seconds=25):
    run(BIN + "/freemix-cli", "new", SHOW)
    assets = SHOW / "assets"
    assets.mkdir(exist_ok=True)
    for color in ("red", "blue"):
        run("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=c={color}:size=160x90",
            "-frames:v", "1", "-threads", "1", assets / (color + ".png"))
    # Green for exactly twelve frames after a restart, otherwise yellow.
    run("ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", f"color=c=yellow:size=160x90:rate={FPS}:duration={clip_seconds}",
        "-vf", "drawbox=color=lime:t=fill:enable='lt(n,12)'", "-threads", "1", "-c:v", "ffv1", assets / "reset.mkv")
    manifest = SHOW / "project.json"
    doc = json.loads(manifest.read_text())
    show = doc["project"]
    rate = {"num": FPS.numerator, "den": FPS.denominator}
    show["settings"]["frame_rate"] = rate
    show["settings"]["video"].update(dims={"width": 160, "height": 90}, rate=rate)
    rows = {i["id"]["value"]: i for i in show["inputs"]}
    for number, name in ((1, "red"), (2, "blue")):
        rows[number]["kind"] = {"Image": {"config": {"asset_uri": f"asset://{name}.png"}}}
    rows[3]["kind"] = {"Media": {"asset_uri": "asset://reset.mkv"}}
    show["main_mix"] = {"desired_program": {"value": 1}, "desired_preview": {"value": 2}}
    show["cue_lists"] = [{"id": 1, "name": "Band", "cues": [{"id": 1, "name": "Back", "actions": ["Cut"]}]}]
    manifest.write_text(json.dumps(doc))


def nearest(value):
    lower, remainder = divmod(value.numerator, value.denominator)
    return lower + int(2 * remainder > value.denominator)


def clocks(d):
    return json.loads(d.feed("clock", "list", "--json"))


def until(read, done, seconds=9):
    end = time.monotonic() + seconds
    while True:
        row = read()
        if done(row):
            return row
        if time.monotonic() >= end:
            raise AssertionError(row)
        time.sleep(.05)


def mark(d, zero, quantum, target, arm):
    # Leave enough preparation time, especially for a second movie reader.
    count = INTERVAL[quantum]
    before = until(lambda: clocks(d), lambda m: (m["tempo"]["position"] / 1_000_000 % count) < count * .42)
    with Client(d) as client:
        arm()
        result = until(lambda: clocks(d).get("launches", {}).get("last") or {},
                       lambda row: row.get("frame", 0) > before["frame"])
        if result.get("state") == "Fired":
            client.agrees(d, f"{target} on {quantum}")
    assert result["state"] == "Fired" and result["quantum"] == quantum and result["target"] == target, result
    frame = result["frame"]
    whole = nearest(Fraction(frame - zero) / (PERIOD * count))
    expected = zero + nearest(PERIOD * count * whole)
    assert frame == expected == result["scheduled_frame"], (frame, expected, result)
    print(f"  {target} on {quantum} {whole}, frame {frame}, measured from {zero}")
    return frame


def retimed_frame(zero, armed, changed):
    # Intersect the two constant-rate trajectories to recover the exact
    # frame on which the nudge landed, independent of the launch estimate.
    period = FPS * 60_000 / (BPM + 10_000)
    elapsed = changed["frame"] - zero
    observed = Fraction(changed["tempo"]["position"], 1_000_000)
    pivot = nearest((elapsed / period - observed) / (1 / period - 1 / PERIOD))
    assert armed["frame"] <= pivot + zero <= changed["frame"], (armed, changed, pivot)
    measured = pivot / PERIOD + (elapsed - pivot) / period
    assert abs(measured - observed) <= Fraction(3, 1_000_000), (measured, observed)
    bars = INTERVAL["Bar"]
    entry = armed["launches"]["armed"]
    target = ((entry["frame"] - zero) // (PERIOD * bars) + 1) * bars
    assert entry["scheduled_frame"] == zero + nearest(target * PERIOD), entry
    due = zero + nearest(pivot + (target - pivot / PERIOD) * period)
    assert changed["frame"] < due < entry["scheduled_frame"], (due, entry, changed)
    return due


def nudge_cut(d, zero):
    until(lambda: clocks(d), lambda m: m["tempo"]["now"]["bar_phase"] < 300_000)
    d.feed("clock", "beat", "arm", "bar", "cut")
    armed = clocks(d)
    d.feed("clock", "beat", "nudge", "10")
    changed = until(lambda: clocks(d), lambda m: m["tempo"]["now"]["milli_bpm"] == BPM + 10_000)
    expected = retimed_frame(zero, armed, changed)
    result = until(lambda: clocks(d)["launches"]["last"], lambda row: row["frame"] > armed["frame"])
    assert result["state"] == "Fired" and result["target"] == "Cut" and result["quantum"] == "Bar", result
    assert result["frame"] == result["scheduled_frame"] == expected, (expected, result)
    print(f"  Cut moved from {armed['launches']['armed']['scheduled_frame']} to {expected} after a 10 BPM nudge")
    return expected


def exercise(d):
    time.sleep(1)
    first = kept(d)
    try:
        return launches(d, first)
    except AssertionError as why:
        # A launch that missed its frame on a machine that lost pictures too says nothing about the beat.
        try:
            kept(d, first)
        except CannotJudge as slow:
            raise CannotJudge(f"{slow}; and before that: {why}") from None
        raise


def launches(d, first):
    d.feed("clock", "tempo", "103.125", "beats=3", "bars=2")
    reading = until(lambda: clocks(d), lambda m: m.get("tempo", {}).get("position", 0) > 0)
    zero = reading["frame"] - nearest(PERIOD * reading["tempo"]["position"] / 1_000_000)
    assert reading["tempo"]["now"]["milli_bpm"] == BPM
    assert d.agent("clocks.list", {})["tempo"]["setup"]["beats"] == 3
    events = []
    # The launches are counted in frames, and music keeps real time. Shorter runs cannot tell 30 from 29.97.
    clock = lambda: zero_time(lambda: readings(d), FPS)
    due = clock() if DURATION >= 60 else None
    began = time.monotonic()
    while True:
        cut = mark(d, zero, "Beat", "Cut", lambda: d.feed("clock", "beat", "arm", "beat", "cut"))
        cue = mark(d, zero, "Bar", {"Cue": {"list": 1, "cue": 1}},
                   lambda: d.agent("clocks.armCue", {"quantum": "bar", "list": "1", "cue": "1"}, "automation"))
        events.extend([("cut", cut - first), ("cue", cue - first)])
        kept(d, first)
        left = DURATION - (time.monotonic() - began)
        if left <= 0:
            break
        # Short runs need a final pair at or beyond the requested length.
        time.sleep(min(55, left))
    if due is not None:
        off = in_time(due, clock)
        print(f"PASS the show kept time with this machine's clock: {off * 1000:+.1f} ms after {time.monotonic() - began:.0f} s")
    fade = mark(d, zero, "Phrase", {"Fade": {"duration_frames": DISSOLVE}},
                lambda: d.agent("clocks.armSwitch", {"quantum": "phrase", "duration_frames": DISSOLVE}, "switch"))
    events.append(("fade", fade - first))
    time.sleep(1)
    d.cut(3)
    d.agent("media.transport", {"input": "3", "action": "restart"}, "media")
    time.sleep(1.25)
    clip = mark(d, zero, "Bar", {"Clip": {"input": 3}},
                lambda: d.agent("clocks.armClip", {"quantum": "bar", "input": "3"}, "media"))
    events.append(("clip", clip - first))
    time.sleep(1)
    events.append(("nudge", nudge_cut(d, zero) - first))
    time.sleep(1)
    kept(d, first)
    # Explicit master loss. This station has no musical MIDI grant.
    d.feed("clock", "tempo", "120", "midi=in")
    lost = until(lambda: clocks(d)["tempo"], lambda t: t["lost"])
    assert not lost["locked"] and lost["now"]["milli_bpm"] == 120000
    d.feed("clock", "tempo", "off")
    assert "tempo" not in clocks(d)
    return first, events


def crash(plan):
    """A launch, then SIGKILL: no orderly save may write what the journal should have."""
    d = Daemon(plan, str(SHOW))
    d.feed("clock", "tempo", "120", "beats=4", "bars=4")
    before = d.program()
    with Client(d) as client:
        assert client.agrees(d, "a snapshot") == before
        d.feed("clock", "beat", "arm", "beat", "cut")
        last = until(lambda: clocks(d).get("launches", {}).get("last") or {}, lambda row: row)
        assert last["state"] == "Fired", last
        after = d.program()
        assert after != before, (before, after)
        # A disk that is asked once has its answer in well under a second here.
        time.sleep(1)
        shown = client.shown()
    d.child.kill()
    d.child.wait(10)
    back = Daemon(plan, str(SHOW))
    found = back.program()
    back.stop()
    assert found == after, f"the launch put {after} on Program, and after a crash the show opens with {found}"
    assert shown == after, f"the client showed {shown} at the crash, not {after}"
    print(f"PASS a crash after a launch opens on the realized Program, input {after}")


def recorded_frames():
    # Use decoded pixels and PTS. No clock desk result counts as a picture.
    raw = run("ffmpeg", "-nostdin", "-v", "error", "-i", whole_film(RECORDING), "-map", "0:v:0",
              "-fps_mode", "passthrough", "-vf", "crop=4:4,scale=1:1,format=rgb24", "-f", "rawvideo", "-", timeout=180)
    rgb = list(zip(raw[0::3], raw[1::3], raw[2::3]))
    pts = run("ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "frame=pts_time",
              "-of", "csv=p=0", RECORDING, timeout=180)
    times = [float(line.split(b",")[0]) for line in pts.splitlines() if line and line[:1].isdigit()]
    assert len(times) == len(rgb) and len(rgb) >= float(FPS) * DURATION, (len(times), len(rgb))
    drift = max(abs((at - times[0]) * float(FPS) - i) for i, at in enumerate(times))
    assert drift < 0.1, f"timestamps drifted by {drift:.3f} frames"
    return rgb, drift


def judge(first, events):
    rgb, drift = recorded_frames()
    for kind, n in events:
        assert 2 <= n < len(rgb) - 14, (n, len(rgb))
        previous, now = rgb[n - 1], rgb[n]
        if kind == "cut":
            good = previous[0] > 200 and previous[2] < 45 and now[0] < 45 and now[2] > 200
        elif kind == "nudge":
            good = previous[0] > 195 and previous[1] > 195 and previous[2] < 45 and now[0] < 45 and now[2] > 200
        elif kind == "cue":
            good = previous[2] > 200 and previous[0] < 45 and now[2] < 45 and now[0] > 200
        elif kind == "fade":
            # Frame zero is the source endpoint. The next picture begins mixing.
            good = (previous[0] > 200 and now[2] < 12 and rgb[n + 1][2] > 12 and
                    rgb[n + DISSOLVE - 1][0] > 12 and rgb[n + DISSOLVE][0] < 12)
        else:
            good = (previous[0] > 195 and all(r < 60 and g > 190 and b < 60 for r, g, b in rgb[n:n + 12])
                    and rgb[n + 12][0] > 195)
        assert good, f"{kind} expected at {first+n}, index {n}, pixels from -3 to +14: {rgb[n-3:n+15]}"
    print(f"PASS {len(events)} exact launches in {len(rgb)} frames at {FPS} fps, maximum timestamp drift {drift:.4f} frames")
    return rgb


def main():
    # Whoever ends this script, as beat_hour.sh does, ends its daemons too.
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    prepare()
    plan = Plan()
    try:
        if os.environ.get("BEAT_PART") != "crash":
            station = Daemon(plan, str(SHOW), "--record-program", str(RECORDING), "--record-on-start")
            start, marks = exercise(station)
            station.stop()
            judge(start, marks)
        crash(plan)
    finally:
        for station in plan.daemons:
            if station.child.poll() is None:
                station.child.kill()
                station.child.wait(10)


if __name__ == "__main__":
    told(main)
