"""The runs behind deep_islands.sh."""
import json, os, signal, socket, subprocess, sys, time

DAEMON, WORK = sys.argv[1], sys.argv[2]
TOKEN, W, H, FPS, DELAY = "operator-" * 5, 1280, 720, 25, 10
TAGS = {"sdr": "color_primaries=bt709:color_trc=bt709:colorspace=bt709"}
CODECS = {"hevc": ["libx265", "-x265-params", "log-level=error"], "h264": ["libx264"]}


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def stream(codec):
    out = "%s/%s.ts" % (WORK, codec)
    # A white mark in the bottom rows moves on every picture, so that the delay can be seen.
    ramp = ("nullsrc=s=%dx%d:r=%d,format=yuv420p10le,geq=lum='if(lt(Y,%d),64+trunc((X*876*2+%d)/%d),if(eq(trunc(X/32),mod(N,40)),940,64))':cb=512:cr=512,setparams=range=tv:%s"
            % (W, H, FPS, H - 64, W - 1, 2 * (W - 1), TAGS["sdr"]))
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", ramp, "-f", "lavfi", "-i", "sine=sample_rate=48000", "-t", "8", "-c:v", *CODECS[codec],
                    "-preset", "ultrafast", "-pix_fmt", "yuv420p10le", "-crf", "1", "-g", "25", "-c:a", "mp2", "-f", "mpegts", out + ".cut.ts"], check=True)
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-stream_loop", "12", "-i", out + ".cut.ts", "-c", "copy", out], check=True)
    return out


def levels(path, row=200):
    """(pixel format, distinct levels in one line, largest error against the ramp) of a picture near the end"""
    kind = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "stream=pix_fmt", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
    raw = subprocess.run(["ffmpeg", "-v", "error", "-sseof", "-2", "-i", path, "-map", "0:v:0", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "yuv420p10le", "-"], capture_output=True).stdout
    line = [raw[2 * (row * W + x)] + 256 * raw[2 * (row * W + x) + 1] for x in range(W)] if len(raw) >= 2 * W * H else [0] * W
    want = [64 + (x * 876 * 2 + W - 1) // (2 * (W - 1)) for x in range(W)]
    return kind, len(set(line)), max(abs(a - b) for a, b in zip(line, want))


def run(codec, linear):
    d = "%s/%s-%s" % (WORK, codec, "linear" if linear else "plain")
    os.makedirs(d + "/home", 0o700)
    env = dict(os.environ, HOME=d + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
    subprocess.run([DAEMON, "serve", d + "/s.freemix", "--port", str(free_port()), "--once"], env=env, check=True, stdout=subprocess.DEVNULL, timeout=30)
    path, srt = d + "/s.freemix/project.json", free_port()
    with open(path) as f:
        doc = json.load(f)
    p = doc["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    ids = [row["id"]["value"] for row in p["inputs"]]
    p["inputs"][0]["kind"] = {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % srt, "mode": "Caller", "reconnect_attempts": 200, "reconnect_delay_ms": 200}}}
    p["input_video_delays"] = [{"input": {"value": ids[0]}, "frames": DELAY}]
    p["main_mix"] = {"desired_program": {"value": ids[0]}, "desired_preview": {"value": ids[1]}}
    with open(path, "w") as f:
        json.dump(doc, f)
    port, control, log = free_port(), "127.0.0.1:%d" % free_port(), open(d + "/log", "w")
    one = str(ids[0])
    words = [DAEMON, "serve", d + "/s.freemix", "--port", str(port), "--native-media", "--allow-network-input", one, "--live-delay", one + "=25", "--record-program", d + "/program.mp4",
             "--record-bitrate-kbps", "50000", "--record-on-start", "--key-fill-input", one, "--key-fill-fill", d + "/fill.mp4", "--key-fill-key", d + "/key.mp4",
             "--key-fill-matte", "luma", "--key-fill-color", "straight", "--key-fill-bitrate-kbps", "50000", "--control-listen", control]
    if linear:
        words += ["--linear-video", "--record-depth", "10", "--key-fill-depth", "10"]
    sender = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-re", "-i", "%s/%s.ts" % (WORK, codec), "-c", "copy", "-f", "mpegts", "srt://127.0.0.1:%d?mode=listener&transtype=live" % srt])
    time.sleep(0.7)
    daemon = subprocess.Popen(words, stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    lane, until = {}, time.time() + 25
    try:
        while time.time() < until and daemon.poll() is None:
            time.sleep(0.5)
        # What the daemon says of the delay, while it runs.
        got = subprocess.run([os.path.dirname(DAEMON) + "/freemix-cli", "remote", control, "live-delay", "status", "--json"], env=dict(env, FREEMIX_CONTROL_TOKEN=TOKEN), capture_output=True, text=True)
        try:
            lane = json.loads(got.stdout)["lanes"][0]
        except (ValueError, KeyError, IndexError):
            print("  no delay status:", (got.stdout + got.stderr)[:400])
    finally:
        if daemon.poll() is None:
            daemon.send_signal(signal.SIGTERM)
        try:
            code = daemon.wait(60)
        except subprocess.TimeoutExpired:
            daemon.kill()
            code = "hung"
        sender.kill()
        sender.wait()
    good = code == 0
    for name in ("program", "fill", "key"):
        kind, count, worst = levels("%s/%s.mp4" % (d, name))
        # A plain show has at most the 220 levels of 8 bits, and must have a picture.
        kept = kind == "yuv420p10le" and count >= 860 and worst <= 3 if linear else 150 <= count <= 256
        good &= kept
        print("%s %s %s: %s, %d levels of 877, largest error %d%s" % (codec, "linear" if linear else "8-bit control", name, kind, count, worst, "" if kept else "  <-- WRONG"), flush=True)
    # The history is full, so its size tells what pictures kept: 10-bit 4:2:0 takes 3 bytes a pixel, RGBA8 takes 4.
    picture = W * H * (3 if linear else 4)
    held = lane.get("used_bytes", 0) / 25 / picture
    delayed = lane.get("delay") == DELAY and lane.get("behind") == DELAY and 0.95 < held < 1.3
    print("  exit %s, live delay of %s frames, on air %s behind, %.2f pictures of %d bytes for each frame of history%s" % (
        code, lane.get("delay"), lane.get("behind"), held, picture, "" if delayed else "  <-- WRONG " + json.dumps(lane)), flush=True)
    good &= delayed
    if not good:
        print(open(d + "/log").read()[-2500:])
    return good


ok = True
for codec in CODECS:
    stream(codec)
    ok &= run(codec, True)
ok &= run("h264", False)
sys.exit(0 if ok else 1)
