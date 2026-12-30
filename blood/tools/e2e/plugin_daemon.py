"""Private Linux fixture for plugin_daemon.sh. Only signal a direct child of this run."""
import array
import copy
import json
import math
import os
from pathlib import Path
import signal
import struct
import subprocess
import sys
import time


WORK = Path(os.environ["FM_WORK"]).resolve()
BIN = Path(os.environ["FM_BIN"]).resolve()
CLI = BIN / "freemix-cli"
HOST = BIN / "freemix-plugin-host"
SHOW = WORK / "show.freemix"
# fmpi_delay.py writes this beside itself; setup installs it as WORK/private/delay.
EDITOR_MARKER = (WORK / "private/delay").with_name("editor-opened")
TRIM = "freemix.reference.trim"
DELAY = "test.stereo.delay"
RATE = 48_000
LOSSES = 10
WINDOW = RATE // 50


def require(ok, detail):
    if not ok:
        raise RuntimeError(detail)


def scan(directory):
    return json.loads(subprocess.check_output([HOST, "--scan", directory], timeout=5))


def setup():
    for folder in ("out", "home", "private", "bundles"):
        (WORK / folder).mkdir(mode=0o700)
    root = WORK / "bundles"
    abi = scan(root)
    for leaf, plugin, version in (("trim", TRIM, 1), ("delay", DELAY, 7)):
        (root / leaf).mkdir()
        (root / leaf / "plugin.ini").write_text(
            f"id={plugin}\nname={leaf}\napi_major={abi['api_major']}\napi_minor={abi['api_minor']}\n"
            f"state_version={version}\ncapability=audio.process\n")
    plugins = {p["id"]: p for p in scan(root)["plugins"]}
    require(set(plugins) == {TRIM, DELAY}, "wrong inventory")
    require(all(p["requested_capabilities"] == ["audio.process"] for p in plugins.values()), "wrong capability")
    worker = WORK / "private/delay"
    worker.write_bytes(Path(__file__).with_name("fmpi_delay.py").read_bytes())
    worker.chmod(0o700)
    for code in ("N", "R", "X"):
        (WORK / "private" / code).write_bytes(code.encode("ascii"))
    # Scanning never chooses an executable or grants access to any strip.
    grants = [dict(input=50, program=str(HOST), plugin=TRIM, state_version=plugins[TRIM]["state_version"]),
              dict(input=52, program=str(worker), plugin=DELAY, latency_frames=37,
                   state_version=plugins[DELAY]["state_version"])]
    (WORK / "private/approval.json").write_text(json.dumps(dict(version=1, plugins=grants)))
    subprocess.run([CLI, "new", SHOW], stdout=subprocess.DEVNULL, check=True)
    (SHOW / "assets").mkdir(exist_ok=True)
    path = SHOW / "project.json"
    doc = json.loads(path.read_text())
    project = doc["project"]
    project["settings"]["video"]["dims"] = dict(width=320, height=180)
    project["main_mix"] = dict(desired_program=dict(value=1), desired_preview=dict(value=2))
    template = next(row for row in project["inputs"] if row["id"]["value"] == 1)
    template["kind"] = "Color"
    strip = next(row for row in project["input_audio_strips"] if row["input"]["value"] == 1)
    for number, hz, db in ((50, 900, -20), (51, 1800, -6), (52, 1200, -6)):
        wave = f"0.1*sin(2*PI*{hz}*t)"
        right = "0.1*sin(2*PI*1800*t)" if number == 52 else wave
        name = f"pilot{number}.wav"
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i",
                        f"aevalsrc='{wave}|{right}':s={RATE}:d=90", "-c:a", "pcm_s16le", SHOW / "assets" / name], check=True)
        project["inputs"].append(dict(copy.deepcopy(template), id=dict(value=number), name=name,
                                      kind=dict(Media=dict(asset_uri=f"asset://{name}"))))
        bits, = struct.unpack("<I", struct.pack("<f", db * 1000.0))
        slot = dict(plugin=TRIM, bypassed=False, latency_frames=0, state_code="",
                    parameters=[dict(name="gain_millidb", bits=bits)])
        slots = [slot]
        if number == 52:
            # "Ug" is the single byte R. The plugin inverts its right input,
            # which cancels strip 51 only if both emerge in sample alignment.
            slots.insert(0, dict(plugin=DELAY, bypassed=False, latency_frames=37, state_code="Ug",
                                 parameters=[dict(name="left", bits=0x3e800000)]))
        row = dict(copy.deepcopy(strip), input=dict(value=number), plugins=dict(slots=slots))
        row["state"].update(follow_video=False, muted=False)
        row["state"]["sends"]["master"] = True
        project["input_audio_strips"].append(row)
    path.write_text(json.dumps(doc))
    print("PASS folder scan and separate per-input approval", flush=True)


def remote(command, row=50, *args):
    return subprocess.run([CLI, "remote", os.environ["CONTROL"], "plugin", command, str(row), "1", *args],
                          stdin=subprocess.DEVNULL, text=True, capture_output=True, timeout=4)


def wait_for(phase, starts, deadline, row=50, latency=0, refused=False):
    status = ""
    while time.monotonic() < deadline:
        result = remote("show", row)
        status = result.stdout.strip()
        if result.returncode == 0 and f" {phase} latency={latency} starts={starts} " in status and (
                "settings=refused" in status) == refused:
            return
        time.sleep(0.05)
    raise RuntimeError(f"expected row {row} {phase} after {starts} starts, last status {status}")


def change(command, *args, refused=False):
    result = remote(command, 52, *args)
    require(result.returncode == 0, f"row 52 {command} failed: {result.stderr}")
    wait_for("running", 2 if command == "restart" else 1, time.monotonic() + 5, 52, 37, refused)
    time.sleep(1.10 if refused else 0.60)


def kill_worker(daemon):
    # Pin the process before checking executable and parent. No name-based kill,
    # no signalling an unrelated child, even if a pid is reused.
    proc = Path("/proc")
    children = set()
    for file in (proc / str(daemon) / "task").glob("*/children"):
        try:
            children.update(map(int, file.read_text().split()))
        except FileNotFoundError:
            continue
    matches = []
    for child in children:
        try:
            if (proc / str(child) / "exe").samefile(HOST):
                matches.append(child)
        except FileNotFoundError:
            continue
    require(len(matches) == 1, f"expected one plugin worker, got {len(matches)}")
    child = matches[0]
    fd = os.pidfd_open(child)
    try:
        path = proc / str(child)
        parent = int((path / "stat").read_text().rsplit(")", 1)[1].split()[1])
        require(parent == daemon and (path / "exe").samefile(HOST), "worker changed before signal")
        signal.pidfd_send_signal(fd, signal.SIGKILL)
    finally:
        os.close(fd)


def exercise(daemon):
    wait_for("running", 1, time.monotonic() + 30)
    wait_for("running", 1, time.monotonic() + 10, 52, 37)
    time.sleep(1.5)
    if EDITOR_MARKER.exists():
        EDITOR_MARKER.unlink()
    opened = remote("editor", 52)
    require(opened.returncode == 0, f"row 52 editor failed: {opened.stderr}")
    deadline = time.monotonic() + 5
    while not EDITOR_MARKER.exists() and time.monotonic() < deadline:
        time.sleep(0.05)
    require(EDITOR_MARKER.exists(), "row 52 editor marker was not written")
    print("PASS editor request opened the running worker's editor", flush=True)
    change("set", "left", "0.75")
    change("state", f"file:{WORK}/private/X", refused=True)
    change("state", f"file:{WORK}/private/N")
    change("bypass", "on")
    change("bypass", "off")
    change("state", f"file:{WORK}/private/R")
    change("restart")
    print("PASS independent worker, nonzero latency, state refusal, bypass and explicit restart", flush=True)
    for loss in range(1, LOSSES + 1):
        started = time.monotonic()
        kill_worker(daemon)
        if loss % 3 == 0:
            wait_for("quarantined", loss, started + 5)
            # Leave a gap long enough to measure before the explicit restart.
            time.sleep(0.25)
            require(remote("restart").returncode == 0, "operator could not release quarantine")
        wait_for("running", loss + 1, started + 5)
        elapsed = time.monotonic() - started
        require(elapsed < 5, f"recovery took {elapsed:.3f} s")
        print(f"PASS worker {loss}/{LOSSES} recovered in {elapsed:.3f} s", flush=True)
        time.sleep(0.55)


def levels(samples, hz):
    # Both tones complete whole cycles in each 20 ms window.
    angle = 2 * math.pi * hz / RATE
    basis = [complex(math.cos(i * angle), math.sin(i * angle)) for i in range(WINDOW)]
    return [2 * abs(sum(x * w for x, w in zip(samples[i:i+WINDOW], basis))) / WINDOW
            for i in range(0, len(samples) - WINDOW + 1, WINDOW)]


def check_delay(left, right, reference):
    gain = levels(left, 1200)
    marker = levels(right, 1800)
    # Each observation must hold for 200 ms, not just one block in a fade.
    start = 0
    starts = []
    for factor, copies in ((0.25, 0), (0.75, 0), (0.75, 2), (1, 2), (0.75, 2), (0.75, 0)):
        run = 0
        for i in range(start, len(gain)):
            good = abs(gain[i] - factor * reference) < 0.002 and abs(marker[i] - copies * reference) < 0.002
            run = run + 1 if good else 0
            if run >= 10:
                starts.append(i + 1 - run)
                start = i + 1
                break
        else:
            raise RuntimeError(f"no recorded gain={factor}, reference copies={copies} after {start*20} ms")
    # The first gain edit lasts 600 ms and the following refused state
    # another 1100 ms. Seeing the first edit alone is insufficient.
    retained = sum(abs(gain[i] - 0.75 * reference) < 0.002 and marker[i] < 0.002
                   for i in range(starts[1], starts[2]))
    require(retained >= RATE // WINDOW, "a refused state replaced the working settings")
    # Following its own restart it must hold the accepted settings while
    # the unrelated reference worker on strip 50 is lost repeatedly.
    aligned = sum(abs(g - 0.75 * reference) < 0.002 and m < 0.002 for g, m in zip(gain[start:], marker[start:]))
    require(aligned >= 5 * RATE // WINDOW, "independent worker failed to restore after restart")
    print("PASS recorded edits and bypass, 37-frame compensated delay cancelled right reference after restart")


def check():
    wav, = (WORK / "out").glob("*.wav")
    raw = subprocess.check_output(["ffmpeg", "-nostdin", "-v", "error", "-i", wav, "-map", "0:a:0",
                                   "-ac", "2", "-ar", str(RATE), "-f", "f32le", "-"])
    stereo = array.array("f", raw)
    samples = stereo[::2]
    target, pilot = levels(samples, 900), levels(samples, 1800)
    reference = 0.1 * 10 ** (-6 / 20)
    check_delay(samples, stereo[1::2], reference)
    settled = [i for i, value in enumerate(target) if abs(value - 0.01) < 0.002 and abs(pilot[i] - reference) < 0.002]
    require(len(settled) >= LOSSES * 5, "no sustained processed sound")
    dry, spans = None, []
    for i in range(settled[0], settled[-1] + 1):
        require(abs(pilot[i] - reference) < 0.004, f"other strip changed at {i*20} ms: {pilot[i]:.5f}")
        require(0.006 < target[i] < 0.105, f"gap or overshoot at {i*20} ms: {target[i]:.5f}")
        if target[i] > 0.085 and dry is None:
            dry = i
        if target[i] < 0.015 and dry is not None:
            spans.append((i - dry) * 20)
            dry = None
    require(len(spans) == LOSSES and max(spans) <= 5000, f"unexpected bypass windows in ms: {spans}")
    print(f"PASS recorded {LOSSES} bypasses and recoveries in ms {spans}, unaffected -6 dB strip continuous")


if __name__ == "__main__":
    if sys.argv[1] == "exercise":
        exercise(int(sys.argv[2]))
    else:
        {"setup": setup, "check": check}[sys.argv[1]]()
