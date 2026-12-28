"""Exercise four real adapter processes. Only an explicit list opens physical outputs."""
import argparse
import copy
import json
import os
import signal
import subprocess
import time
from pathlib import Path

from decklink_fixture import HEIGHT, WIDTH, png, standin
from output_routes import COLS, FPS, HOUR, QUICK, RATE, ROWS, duration_options, judge, marker, require


def card_rows(tick):
    # A small, sharp source fits both the simulator and the 1080p show.
    bits = marker(tick)
    for row in range(ROWS):
        line = bits[row * COLS:(row + 1) * COLS]
        yield b"".join(bytes([235 if bit else 20]) * (WIDTH // COLS) for bit in line) * (HEIGHT // ROWS)


def clip(path, seconds):
    # Ten milliseconds of diagnostic signal in the first frame of every
    # second. The channels have independent frequencies so a swap is visible.
    pulses = "|".join(f"0.125*sin(2*PI*{hz}*t)*lt(mod(n,{RATE}),{RATE // 100})" for hz in (1000, 1500))
    args = ["ffmpeg", "-v", "error", "-nostdin", "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{WIDTH}x{HEIGHT}",
            "-r", str(FPS), "-i", "pipe:0", "-f", "lavfi", "-i", f"aevalsrc='{pulses}':s={RATE}:d={seconds}",
            "-c:v", "ffv1", "-pix_fmt", "yuv420p", "-c:a", "pcm_s16le", path]
    with subprocess.Popen(args, stdin=subprocess.PIPE) as process:
        with process.stdin:
            for tick in range(seconds * FPS):
                process.stdin.write(b"".join(card_rows(tick)))
        require(process.wait(timeout=45) == 0, "failed to encode counter and diagnostic pulses")


def routes(project, physical):
    rate = dict(num=FPS, den=1)
    width, height = (1920, 1080) if physical else (WIDTH, HEIGHT)
    project["settings"]["frame_rate"] = rate
    project["settings"]["video"].update(dims=dict(width=width, height=height), rate=rate)
    project["automix"]["enabled"] = False
    project["main_mix"].update(desired_program=dict(value=50), desired_preview=dict(value=51))
    row = project["inputs"][0]
    original = project["input_audio_strips"][0]
    for strip in project["input_audio_strips"]:
        strip["state"]["muted"] = True
    # Alias flips keep every cell tied to one frame and one audio clock.
    def alias(horizontal):
        return dict(Alias=dict(target=dict(value=50), crop=None, opacity=255, mask=None,
                               effects=[dict(name="flip", parameters=[int(horizontal), int(not horizontal)])]))

    inputs = [dict(Media=dict(asset_uri="asset://counter.mkv")), alias(True), alias(False),
              dict(Image=dict(config=dict(asset_uri="asset://mark.png")))]
    for n, kind in enumerate(inputs, 50):
        project["inputs"].append(dict(copy.deepcopy(row), id=dict(value=n), name=f"Clock {n}", kind=kind))
        strip = dict(copy.deepcopy(original), input=dict(value=n))
        strip["state"].update(muted=n > 51, follow_video=False, balance=10_000 if n == 51 else 0)
        strip["state"]["sends"]["master"] = n == 50
        project["input_audio_strips"].append(strip)
    project["audio_buses"].extend(dict(id=dict(value=i), name=f"Test {i}",
                                       sends=[] if i == 103 else [dict(destination=dict(value=103))])
                                  for i in (101, 102, 103))
    one = dict(Output=dict(slot=1))
    wall = dict(MultiView=dict(cells=[one, dict(Output=dict(slot=2)), "Program", dict(Input=dict(input=dict(value=52)))]))
    nested = dict(MultiView=dict(cells=[dict(Output=dict(slot=3)), one, dict(Mix=dict(number=1)), dict(Input=dict(input=dict(value=51)))]))
    plans = [("Program", dict(Channels=dict(channels=[1])), "Master"),
             ("Preview", "Clean", "FollowVideo"),
             (wall, "Clean", dict(Bus=dict(bus=dict(value=103)))),
             (nested, "Clean", "FollowVideo")]
    project["logical_outputs"] = [dict(slot=i, output=dict(value=i), source=video, overlays=overlays, audio=audio)
                                  for i, (video, overlays, audio) in enumerate(plans, 1)]


def fixture(root, physical, seconds):
    from data_daemon import BIN, read

    show = root / "routes.freemix"
    read(str(Path(BIN) / "freemix-cli"), "new", show)
    path = show / "project.json"
    doc = json.loads(path.read_text())
    routes(doc["project"], physical)
    assets = show / "assets"
    assets.mkdir(exist_ok=True)
    clip(assets / "counter.mkv", seconds + (180 if physical else 45))
    png(assets / "mark.png", lambda x, y: (255, 255, 255, 255) if x >= WIDTH - WIDTH // COLS and
        y < HEIGHT // ROWS else (0, 0, 0, 0))
    path.write_text(json.dumps(doc))
    return str(show)


def grants(root, cards, ffmpeg):
    from data_daemon import BIN

    mode = "1920x1080" if cards else f"{WIDTH}x{HEIGHT}"
    if not cards:
        cards = [f"wire{i}" for i in range(1, 5)]
        ffmpeg = standin(root / "cards", cards)
    adapter = Path(BIN).absolute() / "freemix-adapter-decklink"
    args = ["--device-adapter", f"dl={adapter}", "--device-ffmpeg", f"dl={ffmpeg}"]
    for n, name in enumerate(cards, 1):
        args.extend(["--device-output", f"{n}=dl/{name}/out,{mode}@{FPS}:rgba:audio=2,output:{n}"])
    return args


def ports(daemon):
    status, raw = daemon.http("GET", "/api/media/status")
    require(status == 200, f"device status returned {status}")
    rows = {}
    for item in json.loads(raw)["device_ports"]:
        device = item["device"]
        if device["kind"] != "device_output":
            continue
        n = device["id"]
        counters = tuple(device[key] for key in ("retries", "lost", "device_dropped")) + (item["gaps"], item["refused"])
        ready = device["state"] == "running" and item["source"] == "output" and not item.get("source_fault")
        rows[n] = (device["presented"], counters, ready)
    return rows


def monitor(daemon, physical, seconds):
    daemon.agent("overlays.take", {"channel": 1, "input": "53"}, "switch")
    deadline = time.monotonic() + 25
    while True:
        start = ports(daemon)
        if set(start) == {1, 2, 3, 4} and all(r[2] and r[0] >= FPS * 2 for r in start.values()):
            break
        require(time.monotonic() < deadline, f"outputs did not settle {start}")
        time.sleep(0.2)
    if physical:
        print(f"READY. Start the synchronized recorder now. Record all four outputs together for {seconds} seconds.", flush=True)
    # Start times of the four simulated adapters differ. Remove the known
    # startup interval by acknowledged frame count, never by image content.
    warmup = {n: row[0] + FPS for n, row in start.items()}
    deadline = time.monotonic() + seconds + (45 if physical else 3)
    while True:
        time.sleep(min(1, max(0, deadline - time.monotonic())))
        now = ports(daemon)
        for n, row in start.items():
            require(n in now and now[n][2] and row[1] == now[n][1], f"output {n} lost delivery {row} to {now.get(n)}")
        if time.monotonic() >= deadline:
            break
    for n, row in start.items():
        require(now[n][0] - row[0] >= seconds * FPS, f"output {n} delivered too few frames")
    return warmup


def exercise(cards, ffmpeg, seconds):
    from data_daemon import Daemon, Run

    root = Path(os.environ["FM_WORK"]).resolve()
    physical = bool(cards)
    plan = Run(root)
    try:
        show = fixture(root, physical, seconds)
        daemon = Daemon(plan, show, *grants(root, cards, ffmpeg), pin_cores=0 if physical else 4)
        try:
            warmup = monitor(daemon, physical, seconds)
        finally:
            if daemon.child.poll() is None:
                daemon.stop()
        if physical:
            print("Playout ended. Use output_routes.py with your four synchronized recordings to judge delivery.")
        else:
            paths = [root / "cards" / f"wire{i}.nut" for i in range(1, 5)]
            judge(paths, seconds, warmup)
    finally:
        plan.close()


def interrupted(*_):
    raise KeyboardInterrupt


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    duration_options(parser)
    parser.add_argument("--decklink-ffmpeg", type=Path, help="absolute path to the operator's DeckLink FFmpeg")
    parser.add_argument("cards", nargs="*", help="four explicit device names, in output order")
    args = parser.parse_args()
    if args.cards or args.hour or args.decklink_ffmpeg:
        if len(args.cards) != 4 or len(set(args.cards)) != 4:
            parser.error("name four different physical connectors")
        if not args.decklink_ffmpeg or not args.decklink_ffmpeg.is_absolute() or not os.access(args.decklink_ffmpeg, os.X_OK):
            parser.error("supply --decklink-ffmpeg with an absolute executable path")
    signal.signal(signal.SIGTERM, interrupted)
    exercise(args.cards, args.decklink_ffmpeg, HOUR if args.hour else QUICK)
