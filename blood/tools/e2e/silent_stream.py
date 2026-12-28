"""Streams without sound in the real daemon. See silent_stream.sh."""
import http.server, json, os, secrets, signal, socket, subprocess, sys, threading, time, urllib.error, urllib.request
from url_lib import *

BIN, WORK = sys.argv[1], sys.argv[2]
OPERATOR = secrets.token_hex(32)
RTSP, FILES, LATER, CALL = 11, 12, 13, 14
NOTE = "the stream has no sound; its pictures are opened alone"
show, log = f"{WORK}/show.freemix", f"{WORK}/daemon.log"
failed = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (f" | {detail}" if detail != "" else ""), flush=True)
    if not good:
        failed.append(name)


def ports(count):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(count)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


rtsp, rtp, rtmp, web, control, files = 0, 0, *ports(4)
srt = udp_socket()
srt, spare = srt.getsockname()[1], srt.close()
HAS_SRT = "srt" in subprocess.run(["ffmpeg", "-hide_banner", "-protocols"], capture_output=True, text=True).stdout.split()
while rtp % 2 or not rtp:
    rtsp, rtp = ports(2)
CONFIG = f"""
logLevel: info
rtspAddress: 127.0.0.1:{rtsp}
rtpAddress: 127.0.0.1:{rtp}
rtcpAddress: 127.0.0.1:{rtp + 1}
rtmpAddress: 127.0.0.1:{rtmp}
hls: no
srt: no
webrtc: no
moq: no
paths:
  all_others:
"""
asked = []


class Files(http.server.BaseHTTPRequestHandler):
    """An endless MPEG-TS stream for each request, as a camera's encoder sends it."""

    def do_GET(self):
        asked.append(self.path)
        self.send_response(200)
        self.send_header("Content-Type", "video/mp2t")
        self.end_headers()
        child = subprocess.Popen(FF + ["-re", "-stream_loop", "-1", "-i", f"{WORK}/mute.mp4", "-c", "copy", "-f", "mpegts", "-"], stdout=subprocess.PIPE)
        try:
            while data := child.stdout.read1(65536):
                self.wfile.write(data)
        except OSError:
            pass
        child.kill()
        child.wait()

    def log_message(self, *_):
        pass


def api(method, path, body=None):
    ask = urllib.request.Request(f"http://127.0.0.1:{web}{path}", method=method, data=json.dumps(body).encode() if body is not None else None,
        headers={"Authorization": f"Bearer {OPERATOR}", "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(ask, timeout=10) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except OSError:
        return 0, b""


def get(path):
    code, data = api("GET", path)
    return json.loads(data) if code == 200 else {}


def feed(number):
    return next((i for i in get("/api/media/status").get("inputs") or [] if i.get("input") == number), {})


def row(number):
    return next((i for i in get("/api/status").get("inputs") or [] if i["id"] == number), {})


def until(what, seconds):
    end = time.time() + seconds
    while not (found := what()) and time.time() < end:
        time.sleep(0.2)
    return found


def playing(number, seconds=90):
    """An input that plays, with the word about its sound settled for a second."""
    return until(lambda: feed(number).get("state") == "playing" and (time.sleep(1) or feed(number).get("state") == "playing"), seconds)


def take(number):
    for turn in range(20):
        now = get("/api/status")
        if now.get("realized_program") == number:
            return True
        if now.get("realized_preview") != number:
            api("POST", "/api/switch/preview", {"input": number, "idempotency_key": secrets.token_hex(8)})
        api("POST", "/api/switch/cut", {"idempotency_key": secrets.token_hex(8)})
        time.sleep(0.5)
    return False


def pictures(seconds=4):
    """How many different pictures Program showed."""
    seen, end = set(), time.time() + seconds
    while time.time() < end:
        code, data = api("GET", "/api/monitor/program")
        if code == 200:
            seen.add(data)
        time.sleep(0.15)
    return len(seen)


def loudest(number, seconds=3):
    """The highest peak of an input before its fader, and that of Program."""
    own, all_of_it, reads, end = 0, 0, 0, time.time() + seconds
    while time.time() < end:
        m = get("/api/audio/meters")
        if m:
            reads += 1
            own = max([own] + [10 ** (r["peak_dbfs"] / 20) for r in m.get("inputs", []) if r["input"] == number and r["peak_dbfs"] > -119])
            all_of_it = max(all_of_it, m.get("program_peak_left", 0), m.get("program_peak_right", 0))
        time.sleep(0.1)
    return own, all_of_it, reads


def told(number):
    return sum(f"input {number}: {NOTE}" in line for line in open(log, errors="replace"))


def sender(name, path):
    return Sender(FF + ["-re", "-stream_loop", "-1", "-i", f"{WORK}/{name}.mp4", "-c", "copy", "-f", "flv", f"rtmp://127.0.0.1:{rtmp}/{path}"], open(f"{WORK}/send-{path}.log", "a"))


# A moving picture for each frame, with a tone or without any sound.
tone = ["-f", "lavfi", "-i", "sine=frequency=1000:sample_rate=48000:duration=20", "-af", "volume=6", "-c:a", "aac", "-ac", "2"]
for name, more in (("mute", []), ("loud", tone)):
    video = ["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "15", "-pix_fmt", "yuv420p"]
    subprocess.run(FF + ["-f", "lavfi", "-i", "testsrc2=s=160x90:r=30:d=20", *more[:4], *video, *more[4:], f"{WORK}/{name}.mp4"], check=True)

subprocess.run([f"{BIN}/freemix-cli", "new", show], check=True, stdout=subprocess.DEVNULL)
saved = json.load(open(f"{show}/project.json"))
project = saved["project"]
# Nothing else in the show can make a sound.
for one in project["inputs"]:
    one["kind"] = "Color"
first = project["inputs"][0]
strip = next(s for s in project["input_audio_strips"] if s["input"] == first["id"])
for number, url in ((RTSP, f"rtsp://127.0.0.1:{rtsp}/still"), (FILES, f"http://127.0.0.1:{files}/camera.ts"), (LATER, f"rtsp://127.0.0.1:{rtsp}/voice")):
    config = {"url": url, "reconnect_attempts": 1000, "reconnect_delay_ms": 500, "timeout_ms": 10000}
    if url.startswith("rtsp"):
        config["transport"] = "RtspTcp"
    project["inputs"].append(dict(json.loads(json.dumps(first)), id={"value": number}, name=f"Camera {number}", kind={"NetworkStream": {"config": config}}))
    project["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": number}))
if HAS_SRT:
    # A dedicated SRT input, which has a reader of its own. The camera listens.
    config = {"url": f"srt://127.0.0.1:{srt}", "mode": "Caller", "reconnect_attempts": 1000}
    project["inputs"].append(dict(json.loads(json.dumps(first)), id={"value": CALL}, name=f"Camera {CALL}", kind={"NetworkStream": {"config": config}}))
    project["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": CALL}))
json.dump(saved, open(f"{show}/project.json", "w"))

server_of_files = http.server.ThreadingHTTPServer(("127.0.0.1", files), Files)
threading.Thread(target=server_of_files.serve_forever, daemon=True).start()
mtx = server(WORK, CONFIG)
still, voice, daemon = sender("mute", "still"), None, None
caller = Sender(FF + ["-re", "-stream_loop", "-1", "-i", f"{WORK}/mute.mp4", "-c", "copy", "-f", "mpegts", f"srt://127.0.0.1:{srt}?mode=listener"], open(f"{WORK}/send-srt.log", "a")) if HAS_SRT else None
os.makedirs(f"{WORK}/home", exist_ok=True)
try:
    until(lambda: "is publishing to path 'still'" in open(f"{WORK}/mtx.log").read(), 20)
    allowed = [word for n in (RTSP, FILES, LATER) for word in ("--allow-network-input", str(n))]
    if HAS_SRT:
        allowed += ["--srt-input", f"{CALL}=caller:127.0.0.1:{srt}"]
    begun = time.time()
    daemon = subprocess.Popen([f"{BIN}/freemixd", "serve", show, "--port", str(web), "--control-listen", f"127.0.0.1:{control}", "--native-media", *allowed],
        stdout=open(log, "a"), stderr=subprocess.STDOUT, env={"PATH": os.environ["PATH"], "HOME": f"{WORK}/home", "FREEMIX_OPERATOR_TOKEN": OPERATOR})
    if not until(lambda: daemon.poll() is not None or get("/api/status"), 60) or daemon.poll() is not None:
        print(open(log).read()[-1500:])
        raise SystemExit("FAIL the daemon was not ready")
    for number, name in ((RTSP, "RTSP"), (FILES, "HTTP"), *([(CALL, "SRT input")] if HAS_SRT else [])):
        up = playing(number)
        print(f"  {name}: plays {time.time() - begun:.1f} s after the start", flush=True)
        now, line = feed(number), row(number)
        check(f"{name}: a stream without sound plays", up, {k: now.get(k) for k in ("state", "fault", "reconnects")})
        check(f"{name}: the input says that it has no sound, and is not offline",
              now.get("sound_fault") == "NoSound" and line.get("silent") is True and line.get("offline") is None, (now.get("sound_fault"), line.get("silent"), line.get("offline")))
        if number != CALL:
            check(f"{name}: that was no loss, and the log says it once", now.get("reconnects") == 0 and told(number) == 1, (now.get("reconnects"), told(number)))
        else:
            # The camera serves one caller and takes a moment to listen again, so a call may fail in between.
            print(f"  {name}: {now.get('reconnects')} failed calls before it played", flush=True)
        calls_before = now.get("reconnects")
        on_air = take(number)
        moving, (own, everything, reads) = pictures(), loudest(number)
        check(f"{name}: its pictures move on Program", on_air and moving >= 5, f"{moving} different")
        check(f"{name}: Program has silence", reads >= 5 and own == 0 and everything == 0, f"{reads} readings, highest {own:.4f} and {everything:.4f}")
        check(f"{name}: it still plays without a gap in its connection", feed(number).get("state") == "playing" and feed(number).get("reconnects") == calls_before)
    check("HTTP: the address was asked for twice, and no more", len(asked) == 2, asked)
    if not HAS_SRT:
        print("SKIPPED without [protocol srt]: the dedicated SRT input", flush=True)
    # The same server, with sound.
    voice = sender("loud", "voice")
    up = playing(LATER)
    now, line = feed(LATER), row(LATER)
    calls = open(f"{WORK}/mtx.log").read().count("is reading from path 'voice'")
    check("with sound: it plays, and nobody says anything of its sound", up and now.get("sound_fault") is None and line.get("silent") is False and told(LATER) == 0,
          (now.get("state"), now.get("sound_fault"), line.get("silent"), told(LATER)))
    check("with sound: one connection was enough", calls == 1, calls)
    on_air = take(LATER)
    own, everything, reads = loudest(LATER)
    check("with sound: Program has it", on_air and own > 0.05 and everything > 0.05, f"{own:.3f} and {everything:.3f}")
    # The first camera is changed for one with a microphone.
    still.stop()
    check("the camera is lost", until(lambda: row(RTSP).get("offline") is not None, 30) and row(RTSP).get("silent") is False, row(RTSP))
    still = sender("loud", "still")
    up = playing(RTSP)
    own, _, _ = loudest(RTSP)
    check("it comes back with sound, and is heard", up and own > 0.05 and row(RTSP).get("silent") is False and feed(RTSP).get("sound_fault") is None,
          f"{own:.3f} {row(RTSP).get('silent')} {feed(RTSP).get('sound_fault')}")
    daemon.send_signal(signal.SIGTERM)
    check("the daemon stops", daemon.wait(60) == 0)
finally:
    if daemon and daemon.poll() is None:
        daemon.kill()
    for one in (still, voice, caller):
        if one:
            one.stop()
    mtx.kill()
if failed:
    print(open(log, errors="replace").read()[-2500:])
print(f"silent_stream: {len(failed)} failed")
sys.exit(1 if failed else 0)
