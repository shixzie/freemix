"""The case of clock_stream.sh. The receiver is an ffmpeg that listens for one RTMP publisher."""
import json, os, secrets, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import stream_lab as lab
from schedule_restart import FAILED, check, note
from stream_show import BIN, Show, target

WORK, KEY = os.environ["FM_WORK"], secrets.token_hex(8)
clip = WORK + "/clip.mp4"
subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30", "-f", "lavfi", "-i", "sine=500:r=48000", "-t", "10", "-c:v", "libx264", "-preset", "veryfast", "-pix_fmt", "yuv420p", "-c:a", "aac", clip], check=True)
PORT = lab.ports(1)[0]


def receiver():
    p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-listen", "1", "-i", "rtmp://127.0.0.1:%d/live/%s" % (PORT, KEY), "-f", "null", "-"], stdin=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    lab.RUNNING.append(p)
    time.sleep(0.4)
    return p


def cli(*words, token=None):
    r = subprocess.run([BIN + "/freemix-cli", "remote", "127.0.0.1:%d" % show.control, *words], capture_output=True, text=True, timeout=20, env=dict(show.env, FREEMIX_CONTROL_TOKEN=token or show.admin))
    if r.returncode:
        check(" ".join(words), False, r.stderr.strip()[:300])
    return r.stdout


def clock(name="Air"):
    """Seconds, state, text, and when that was."""
    before = time.time()
    rows = json.loads(cli("clock", "list", "--json"))["clocks"]
    row = next(r for r in rows if r["definition"]["name"] == name)
    return None if row.get("value_ms") is None else row["value_ms"] / 1000, row["state"], row["text"], (before + time.time()) / 2


def on_air():
    """Asks often: when the state was first seen to be live, and by how much that can be late."""
    last = time.time()
    while time.time() - begun < 30:
        now = show.state(1)["state"]
        if now == "live":
            return time.time(), time.time() - last
        last = time.time()
        time.sleep(0.02)
    check("the stream is on air", False, now)
    return time.time(), 0


try:
    show = Show(WORK + "/show", [target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % PORT, KEY), target(2, "Rtmp", "rtmp://127.0.0.1:%d/live" % PORT, "x" + KEY)], clip, [KEY], size=(320, 180))
    cli("clock", "add", "stream", "Air", "target=1")
    cli("clock", "add", "stream", "Other", "target=2")
    first = clock()
    check("a stream that was never on air has no time", first[1] in ("Idle", "Stopped", "Unavailable") and not first[0], first[:3])
    one = receiver()
    begun = time.time()
    show.start(1)
    live, slack = on_air()
    time.sleep(4)
    c = clock()
    check("its clock runs from the first connection", c[1] == "Running" and abs(c[0] - (c[3] - live)) < 0.3 + slack, "%s, %.2f s after it was seen on air" % (c[:3], c[3] - live))
    check("the other stream's clock does not", clock("Other")[1] != "Running", clock("Other")[:3])
    r = subprocess.run([BIN + "/freemix-cli", "agent", "call", "clocks.list", "{}", "--control", "127.0.0.1:%d" % show.control], capture_output=True, text=True, env=dict(show.env, FREEMIX_CONTROL_TOKEN=show.token))
    check("an agent reads it as well", '"kind":"stream"' in r.stdout and '"stream":"1"' in r.stdout, r.stderr[-200:])
    was = show.state(1)["reconnects"]
    one.kill()
    one.wait()
    gone = lab.wait(20, lambda: show.state(1)["state"] != "live")
    lost = clock()
    check("the receiver is lost, and the clock goes on", bool(gone) and lost[1] == "Running" and abs(lost[0] - (lost[3] - live)) < 0.3 + slack, "%s, the stream is %s" % (lost[:3], show.state(1)["state"]))
    time.sleep(1)
    two = receiver()
    check("the stream comes back", show.live(1, 30) and show.state(1)["reconnects"] > was, "%d reconnects" % show.state(1)["reconnects"])
    time.sleep(2)
    c = clock()
    check("the clock has counted all of it", c[1] == "Running" and abs(c[0] - (c[3] - live)) < 0.3 + slack, "%s, %.2f s after it was first on air" % (c[:3], c[3] - live))
    show.stop(1)
    ended = time.time()
    show.off(1)
    held = clock()
    time.sleep(1.5)
    c = clock()
    check("it stands when the stream is stopped", c[1] == "Stopped" and c[0] == held[0] and abs(c[0] - (ended - live)) < 0.4 + slack, "%s, stopped after %.2f s" % (c[:3], ended - live))
    two.kill()
    two.wait()
    three = receiver()
    begun = time.time()
    show.start(1)
    live, slack = on_air()
    time.sleep(2)
    c = clock()
    check("and starts from zero the next time", c[1] == "Running" and abs(c[0] - (c[3] - live)) < 0.3 + slack, "%s, %.2f s after it was seen on air" % (c[:3], c[3] - live))
    show.stop(1)
    show.off(1)
    show.end()
finally:
    lab.end_all()
print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)) if FAILED else "PASS clock_stream")
sys.exit(bool(FAILED))
