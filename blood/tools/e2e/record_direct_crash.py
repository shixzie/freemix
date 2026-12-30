"""The launches of record_direct_crash.sh. Program, a camera that is stored as it comes and a published camera each have a folder of
their own, so only the pass of each mends what lies in it. With one folder for all, the first pass would mend everything."""
import glob, hashlib, json, os, re, secrets, signal, socket, struct, subprocess, sys, time
from program_film import whole_film

BIN, DIR = os.environ["FM_BIN"], os.environ["FM_WORK"]
W, H, FPS, CAM, PUSHED = 320, 180, 30, 101, 102
KEY = "k" + secrets.token_hex(20)
# A launch has this long until each of its three recordings has so many whole fragments.
LIMIT, FRAGMENTS = 90, 4
FAILED, CHILDREN = [], []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (" | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)
    return good


def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def start(name, args, **more):
    with open("%s/%s.log" % (DIR, name), "w") as out:
        p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out, stderr=out, **more)
    CHILDREN.append(p)
    return p


def build_show():
    subprocess.run([BIN + "/freemix-cli", "new", DIR + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    with open(DIR + "/s.freemix/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    first = p["inputs"][0]
    strip = next(s for s in p["input_audio_strips"] if s["input"] == first["id"])
    for cam, config in ((CAM, {"url": "rtsp://127.0.0.1:%d/cam" % RTSP, "transport": "RtspTcp", "reconnect_attempts": 1000}),
                        (PUSHED, {"url": "rtmp://127.0.0.1:%d/live" % PUSH, "mode": "Listener", "reconnect_attempts": 1000})):
        row, sound = json.loads(json.dumps(first)), json.loads(json.dumps(strip))
        row.update(id={"value": cam}, name="Cam %d" % cam, kind={"NetworkStream": {"config": config}})
        sound["input"] = {"value": cam}
        p["inputs"].append(row)
        p["input_audio_strips"].append(sound)
    with open(DIR + "/s.freemix/project.json", "w") as f:
        json.dump(whole, f)


def send(name, url):
    """An encoder that dials again whenever the other side is gone."""
    one = "ffmpeg -nostdin -v error -re -f lavfi -i testsrc2=s=%dx%d:r=%d -f lavfi -i sine=440:r=48000 -c:v libx264 -preset ultrafast -tune zerolatency " \
          "-g 15 -pix_fmt yuv420p -c:a aac -ac 2 -f flv %s" % (W, H, FPS, url)
    start(name, ["sh", "-c", "while :; do %s; sleep 0.3; done" % one], start_new_session=True)


def files(folder):
    return sorted(glob.glob("%s/%s/*.mp4" % (DIR, folder)))


def fragments(path):
    """Whole ones. Counted and not weighed: a picture that stands still makes a small file."""
    at, count, size = 0, 0, os.path.getsize(path)
    with open(path, "rb") as f:
        while at + 8 <= size:
            f.seek(at)
            length, kind = struct.unpack(">I4s", f.read(8))
            if length < 8 or at + length > size:
                break
            count += kind == b"mdat"
            at += length
    return count


def launch(n):
    """Until each of the three folders has a new file with some fragments in it. By then the launch has said all it has to say."""
    before = {d: files(d) for d in FOLDERS}
    # No Admin token: the daemon refuses one without --control-listen, and nothing here needs either.
    env = dict(os.environ, HOME=DIR + "/home", FREEMIX_OPERATOR_TOKEN=secrets.token_hex(32))
    env.pop("FREEMIX_ADMIN_TOKEN", None)
    d = start("launch%d" % n, ARGS, env=env)
    begun, new = time.time(), {}
    while time.time() - begun < LIMIT and d.poll() is None:
        new = {x: {os.path.basename(f): fragments(f) for f in files(x) if f not in before[x]} for x in FOLDERS}
        if all(any(count >= FRAGMENTS for count in x.values()) for x in new.values()):
            print("  launch %d: whole fragments after %.1f s: %s" % (n, time.time() - begun, new), flush=True)
            return d
        time.sleep(0.2)
    how = "still runs" if d.poll() is None else "ended by itself with %d" % d.returncode
    check("launch %d has %d whole fragments of each recording within %d s" % (n, FRAGMENTS, LIMIT), False, "after %.1f s the daemon %s; reached: %s" % (time.time() - begun, how, new))
    with open("%s/launch%d.log" % (DIR, n)) as f:
        print(f.read()[-3000:])
    raise SystemExit(1)


def told(n):
    """What the launch said of older recordings, in its order: ("recovered", 1) for each word with a count."""
    out = []
    with open("%s/launch%d.log" % (DIR, n)) as f:
        for line in f:
            if line.startswith("FREEMIXD_RECORDING_RECOVERY\t"):
                out.append((re.search(r"status=(\w+)", line).group(1), int(re.search(r"count=(\d+)", line).group(1))))
            if line.startswith("FREEMIXD_ISO_RECOVERY\t"):
                out += [(word, int(count)) for word, count in re.findall(r"(recovered|locked|failed|elsewhere)=(\d+)", line) if count != "0"]
    return out


def play(paths, least=30):
    bad = []
    for path in paths:
        r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-xerror", "-i", path, "-map", "0", "-f", "null", "-"], capture_output=True, text=True)
        c = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-select_streams", "v", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", path],
                           capture_output=True, text=True)
        if r.returncode or r.stderr or c.stderr or int(c.stdout.strip() or 0) < least:
            bad.append((os.path.basename(path), c.stdout.strip(), (r.stderr + c.stderr)[:200]))
    return bad


FOLDERS = ("program", "direct", "push")
for name in FOLDERS + ("spare", "home", "grants"):
    os.makedirs("%s/%s" % (DIR, name))
# The daemon refuses a publisher file in a folder that others may write, and FM_WORK may be one.
for name in ("home", "grants"):
    os.chmod("%s/%s" % (DIR, name), 0o700)
HTTP, RTSP, RTMP, PUSH = ports(4)
build_show()
with open(os.open(DIR + "/grants/publishers.json", os.O_WRONLY | os.O_CREAT, 0o600), "w") as f:
    json.dump({"version": 1, "port": PUSH, "publishers": [{"input": PUSHED, "app": "live", "key_sha256": hashlib.sha256(KEY.encode()).hexdigest(), "channels": 2}]}, f)
with open(DIR + "/mtx.yml", "w") as f:
    f.write("logLevel: warn\nrtspAddress: 127.0.0.1:%d\nrtspTransports: [tcp]\nrtmpAddress: 127.0.0.1:%d\nhls: no\nsrt: no\nwebrtc: no\nmoq: no\npaths:\n  all_others:\n" % (RTSP, RTMP))
ARGS = [BIN + "/freemixd", "serve", DIR + "/s.freemix", "--native-media", "--port", str(HTTP), "--allow-network-input", str(CAM),
        "--record-program", DIR + "/program/show.mp4", "--record-on-start",
        "--record-direct", "%d=%s/direct/cam.mp4" % (CAM, DIR), "--record-direct-fallback-dir", DIR + "/spare",
        "--rtmp-publishers", DIR + "/grants/publishers.json", "--rtmp-record", "%d=%s/push/encoder.mp4" % (PUSHED, DIR)]
# Stopped from outside it still ends its senders, which dial for ever.
signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
try:
    start("mtx", [DIR + "/mediamtx/mediamtx", DIR + "/mtx.yml"])
    time.sleep(1)
    send("cam", "rtmp://127.0.0.1:%d/cam" % RTMP)
    send("push", "rtmp://127.0.0.1:%d/live/%s" % (PUSH, KEY))

    first = launch(1)
    check("the first launch has nothing to say", told(1) == [], told(1))
    first.kill()
    first.wait()
    old = [f for d in FOLDERS for f in files(d)]

    # The same command. Each folder's own pass mends its file, the direct and the published one's last of all.
    second = launch(2)
    check("after a crash each recording is mended, and none is said to stay open", told(2) == [("recovered", 1)] * 3, told(2))
    program = whole_film(DIR + "/program/show.mp4")
    check("the crash left one complete Program recording", program == DIR + "/program/show.mp4", program)
    bad = play(old)
    check("the three files of the crash play whole", len(old) == 3 and not bad, bad)
    second.kill()
    second.wait()
    lost = [f for f in files("direct") if f not in old]

    # The direct recording's disk did not come up: the empty folder under it is there, and the manifest in the fallback folder.
    os.rename(DIR + "/direct", DIR + "/away")
    os.mkdir(DIR + "/direct")
    third = launch(3)
    said = told(3)
    check("a recording whose disk is gone is said to be open, once, as the last word",
          sorted(said[:-1]) == [("elsewhere", 1), ("recovered", 1), ("recovered", 1)] and said[-1:] == [("open", 1)], said)
    third.send_signal(signal.SIGTERM)
    check("the third launch ends in order", third.wait(60) == 0)

    os.rename(DIR + "/direct", DIR + "/empty")
    os.rename(DIR + "/away", DIR + "/direct")
    fourth = launch(4)
    check("with the disk back it is mended, and nothing is open any more", told(4) == [("recovered", 1)], told(4))
    bad = play(lost)
    check("the file that had been left open plays whole", len(lost) == 1 and not bad, bad or lost)
    fourth.send_signal(signal.SIGTERM)
    check("the last launch ends in order", fourth.wait(60) == 0)
finally:
    for p in CHILDREN:
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGKILL) if os.getpgid(p.pid) == p.pid else p.kill()
            except ProcessLookupError:
                pass
if FAILED:
    print("FAIL %d check(s): %s" % (len(FAILED), "; ".join(FAILED)))
sys.exit(1 if FAILED else 0)
