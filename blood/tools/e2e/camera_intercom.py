"""See camera_intercom.sh. Camera A is input 3 and hears output 2, camera B is input 4 and hears output 3.
With FM_WITHOUT_OMT there is no camera A: nobody comes from its place, and what goes there is not looked at."""
import copy, math, types
from omt_show import *
from intercom_daemon import Operator, tone
from program_film import whole_film

OPERATOR_HZ, A_HZ, B_HZ = 900, 250, 620   # FFmpeg makes B 3 dB softer when it doubles the one channel; the reference sends 250 Hz on the left and 500 Hz on the right
FF = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error"]
LEVEL = 0.25
OMT = not os.environ.get("FM_WITHOUT_OMT")


def srt_network(port):
    return {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % port, "mode": "Listener", "reconnect_attempts": 200, "reconnect_delay_ms": 200, "jitter_ms": 120}}}


def shape(srt_back):
    def change(p):
        for n in (3, 4):
            strip = next(s for s in p["input_audio_strips"] if s["input"]["value"] == n)
            strip["state"]["sends"]["master"] = False
        for row in p["inputs"]:
            if row["id"]["value"] == 1:
                row["kind"] = "Color"   # silent, so all that a return carries is intercom
        have = [o["id"]["value"] for o in p["outputs"]]
        for n in (2, 3):
            if n not in have:
                p["outputs"].append(dict(copy.deepcopy(p["outputs"][0]), id={"value": n}, name="Return %d" % n))
        p["stream_targets"] = [{"id": 6, "name": "Return B", "protocol": "Srt", "endpoint": "srt://127.0.0.1:%d" % srt_back, "backup_endpoint": None, "key": "b",
                                "output": {"value": 3}, "startup": "Stopped", "running": False, "video_bitrate_kbps": 1500, "reconnect_delay_ms": 200,
                                "reconnect_attempts": 200, "srt_latency_ms": 120}]
    return change


class Srt(Process):
    """What camera B hears, as FFmpeg decodes it: the left side of the stream's only sound."""
    def __init__(self, port):
        self.path_out = WORK + "/b%d.f32" % port
        super().__init__("srt-return", FF + ["-y", "-i", "srt://127.0.0.1:%d?mode=listener&transtype=live" % port, "-map", "0:a:0", "-af", "pan=mono|c0=c0",
                                             "-ar", "48000", "-f", "f32le", "-flush_packets", "1", self.path_out])

    def last(self, seconds):
        try:
            with open(self.path_out, "rb") as f:
                size = f.seek(0, 2) // 4
                want = int(seconds * 48000)
                f.seek(max(0, size - want) * 4)
                return list(memoryview(f.read(want * 4)).cast("f"))
        except (OSError, TypeError, ValueError):
            return []

    def bytes(self):
        return os.path.getsize(self.path_out) if os.path.exists(self.path_out) else 0


def one(turn):
    srt_in, srt_back, control = free_port(), free_port(), free_port()
    a = Peer("play", "CameraA", "seconds=100") if OMT else None
    path = bundle("cameras%d" % turn, 640, 360, 25, 1, ({3: network()} if OMT else {}) | {4: srt_network(srt_in)}, program=1, preview=2, change=shape(srt_back))
    air = WORK + "/air%d.mkv" % turn
    omt = ["--omt-input", "3=127.0.0.1:%d" % a.port(), "--omt-output", "2=127.0.0.1:6502", "--omt-output-name", "2=Return A"] if OMT else []
    d = Daemon(path, *omt, "--srt-input", "4=listener:127.0.0.1:%d" % srt_in, "--talk-desk", "--allow-stream", "6", "--srt-output", "6=caller:127.0.0.1:%d" % srt_back,
               "--control-listen", "127.0.0.1:%d" % control, "--record-program", air, "--record-on-start")
    b = Process("cameraB", FF + ["-re", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=25", "-f", "lavfi", "-i", "sine=%d:r=48000,volume=2" % B_HZ, "-ac", "2", "-c:v", "libx264",
                                 "-preset", "ultrafast", "-tune", "zerolatency", "-g", "25", "-c:a", "aac", "-f", "mpegts", "srt://127.0.0.1:%d?mode=caller&transtype=live" % srt_in])

    def cli(*words):
        r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % control, *map(str, words)], env=dict(os.environ, FREEMIX_CONTROL_TOKEN=OPERATOR),
                           capture_output=True, text=True, timeout=30)
        if r.returncode:
            check("freemix-cli " + " ".join(map(str, words)), False, (r.stdout + r.stderr).strip())
        return r.stdout

    if OMT:
        check("camera A arrives over OMT", until(lambda: d.input(3).get("pictures", 0) > 25, 20), d.input(3).get("state"))
    check("camera B arrives over SRT", until(lambda: next((i for i in d.media().get("inputs", []) if i["input"] == 4 and i["state"] == "playing"), None), 30))
    back = Srt(srt_back)
    d.do("/api/stream/start", target=6)
    check("the SRT return runs", until(lambda: back.bytes() > 48000 * 4, 30), back.text()[-300:])
    cli("intercom", "set", 1, "name=To camera A", "listener=3", "output=2")
    cli("intercom", "set", 2, "name=To camera B", "listener=4", "output=3")

    def heard(name, at_a, at_b):
        """Exactly these are heard: at A as (Hz, amplitude) by side from the reference, at B as {Hz: amplitude}."""
        time.sleep(2.5)   # past the buffers of both links
        if OMT:
            camera_a(name, at_a)
        x = back.last(0.5)
        levels = {hz: round(tone(x, hz), 4) for hz in (A_HZ, B_HZ, OPERATOR_HZ)} if len(x) == 24000 else {}
        good = levels and all((v > 0.1) if hz in at_b else v < 0.001 for hz, v in levels.items())
        check(name + ": camera B's return", good, "%s for %s" % (levels, at_b))

    def camera_a(name, at_a):
        r = Peer("watch", "omt://127.0.0.1:6502", "seconds=4").report()
        sides = [tuple(map(float, x.split(":"))) for x in r.get("tones", "").split(",") if x]
        good = len(sides) == 2 and all((abs(hz - want) <= 4 and abs(level / 1000 - (LEVEL if want == OPERATOR_HZ else LEVEL / math.sqrt(2))) < 0.01) if want else level < 1 for (hz, level), want in zip(sides, at_a))
        check(name + ": camera A's return", good, "%s for %s" % (r.get("tones", brief(r)), at_a))

    heard("nobody talks", (0, 0), ())
    desk = Operator(types.SimpleNamespace(control=control, keys={"OPERATOR": OPERATOR}))
    desk.level = LEVEL
    desk.start()
    desk.talk(1, True)
    heard("the operator talks to A", (OPERATOR_HZ, OPERATOR_HZ), ())
    desk.talk(1, False)
    desk.talk(2, True)
    heard("the operator talks to B", (0, 0), (OPERATOR_HZ,))
    desk.talk(2, False)
    if OMT:
        for channel in (1, 2):
            cli("intercom", "talk", channel, 3)
        heard("camera A's operator talks on both", (0, 0), (A_HZ,))
        for channel in (1, 2):
            cli("intercom", "end", channel, 3)
    for channel in (1, 2):
        cli("intercom", "talk", channel, 4)
    heard("camera B's operator talks on both", (B_HZ, B_HZ), ())
    for channel in (1, 2):
        cli("intercom", "end", channel, 4)
    heard("the keys go up", (0, 0), ())
    check("the operator's session had no fault", desk.why is None, "%s%s" % (desk.why + "; " if desk.why else "", desk.lateness()))
    desk.on = False
    desk.join(3)
    d.end("cameras")
    for p in (a, b, back):
        if p:
            p.stop()
    raw = subprocess.run(FF + ["-i", whole_film(air), "-map", "0:a:0", "-f", "f32le", "-ac", "2", "-ar", "48000", "-"], capture_output=True).stdout
    top = max(map(abs, memoryview(raw[:len(raw) // 4 * 4]).cast("f")), default=1.0)
    # Every look above waits 2.5 s: five of them, and with camera A one more and twenty seconds of its watching.
    check("nothing of all this was on air", len(raw) > (30 if OMT else 12.5) * 384000 and top < 0.0001, "%.6f at most in %d s" % (top, len(raw) // 384000))


for turn in range(int(os.environ.get("FM_RUNS", "3"))):
    print("--- run %d" % (turn + 1), flush=True)
    one(turn)
    if FAILED:
        break
finish()
