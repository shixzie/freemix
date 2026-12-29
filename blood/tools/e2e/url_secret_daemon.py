"""A protected camera in the real daemon: its login must be found nowhere. See url_secret_daemon.sh."""
import json, os, re, secrets, signal, socket, subprocess, sys, time, urllib.error, urllib.request, zipfile
from url_lib import *

BIN, WORK = sys.argv[1], sys.argv[2]
USER, WORD = "PLANTEDuser", "PLANTED@s+w&rd"
# As typed, as a URL holds it, and as basic authentication sends it.
FORMS = [b"PLANTED", b"UExBTlRFRHVzZXI6"]
CONFIG = f"""
logLevel: info
rtspAuthMethods: [digest]
rtspAddress: 127.0.0.1:8554
rtpAddress: 127.0.0.1:8000
rtcpAddress: 127.0.0.1:8001
rtmpAddress: 127.0.0.1:1935
hls: no
srt: no
webrtc: no
moq: no
authInternalUsers:
  - user: any
    ips: ['127.0.0.1']
    permissions: [{{action: publish}}]
  - user: {USER}
    pass: '{WORD}'
    permissions: [{{action: read}}]
paths:
  all_others:
"""
OPERATOR, VIEWER, ADMIN = (secrets.token_hex(32) for _ in range(3))
show, home, log = f"{WORK}/show.freemix", f"{WORK}/home", f"{WORK}/daemon.log"
failed = []


def check(name, good, detail=""):
    print(("PASS " if good else "FAIL ") + name + (f" | {detail}" if detail != "" else ""), flush=True)
    if not good:
        failed.append(name)


def ports():
    held = [socket.socket() for _ in range(2)]
    for s in held:
        s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def api(method, path, body=None, token=None):
    ask = urllib.request.Request(f"http://127.0.0.1:{http}{path}", method=method, data=json.dumps(body).encode() if body else None,
        headers={"Authorization": f"Bearer {token or OPERATOR}", "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(ask, timeout=10) as r:
            return r.status, r.read()
    except urllib.error.HTTPError as e:
        return e.code, e.read()
    except OSError:
        return 0, b""


def start(*options):
    global http, control
    http, control = ports()
    env = {"PATH": os.environ["PATH"], "HOME": home, "FREEMIX_OPERATOR_TOKEN": OPERATOR, "FREEMIX_VIEWER_TOKEN": VIEWER, "FREEMIX_ADMIN_TOKEN": ADMIN}
    child = subprocess.Popen([f"{BIN}/freemixd", "serve", show, "--port", str(http), "--control-listen", f"127.0.0.1:{control}", *options],
        stdout=open(log, "a"), stderr=subprocess.STDOUT, env=env)
    for _ in range(300):
        if child.poll() is not None or api("GET", "/api/status")[0] == 200:
            break
        time.sleep(0.2)
    if child.poll() is not None or api("GET", "/api/status")[0] != 200:
        print(open(log).read()[-1500:])
        raise SystemExit("FAIL the daemon was not ready")
    return child


def inside(data):
    return any(f in data for f in FORMS)


def processes():
    """What leaks, and whether an FFmpeg that reads its script from stdin was there to look at."""
    leaks, reader = [], False
    for name in os.listdir("/proc"):
        if name.isdigit() and int(name) != os.getpid():
            for part in ("cmdline", "environ"):
                try:
                    data = open(f"/proc/{name}/{part}", "rb").read()
                except OSError:
                    continue
                reader = reader or (part == "cmdline" and b"ffmpeg" in data and b"pipe:0" in data)
                if inside(data):
                    leaks.append(f"{name}/{part}")
    return leaks, reader


def files(*tops):
    leaks, count = [], 0
    for top in tops:
        for where, _, names in os.walk(top) if os.path.isdir(top) else [(os.path.dirname(top), [], [os.path.basename(top)])]:
            for n in names:
                path = os.path.join(where, n)
                if os.path.isfile(path):
                    count += 1
                    if inside(open(path, "rb").read()):
                        leaks.append(path)
    return leaks, count


def rows(o):
    if isinstance(o, dict):
        if isinstance(o.get("inputs"), list) and o["inputs"] and "kind" in o["inputs"][0]:
            return o["inputs"]
        o = list(o.values())
    for v in o if isinstance(o, list) else []:
        found = rows(v)
        if found:
            return found


os.makedirs(home, exist_ok=True)
beep_flash(f"{WORK}/av.mp4", 200)
first = start("--sim")
first.send_signal(signal.SIGTERM)
first.wait(60)
saved = json.load(open(f"{show}/project.json"))
row = rows(saved)[0]
camera = row["id"]["value"] if isinstance(row["id"], dict) else row["id"]
row["kind"] = {"NetworkStream": {"config": {"url": "rtsp://127.0.0.1:8554/live", "transport": "RtspTcp", "reconnect_attempts": 3, "credential": "gate"}}}
json.dump(saved, open(f"{show}/project.json", "w"))
os.makedirs(f"{WORK}/vault", mode=0o700)
with open(f"{WORK}/vault/gate.json", "w") as f:
    json.dump({"version": 1, "address": "rtsp://127.0.0.1:8554", "user": USER, "password": WORD}, f)
os.chmod(f"{WORK}/vault/gate.json", 0o600)

mtx = server(WORK, CONFIG)
sender = Sender(FF + ["-re", "-i", f"{WORK}/av.mp4", "-c", "copy", "-f", "flv", "rtmp://127.0.0.1:1935/live"], open(f"{WORK}/send.log", "w"))
daemon = None
try:
    time.sleep(3)
    daemon = start("--native-media", "--allow-network-input", str(camera), "--network-secret", f"gate={WORK}/vault/gate.json")
    said, leaks, reader, state = b"", [], False, "?"
    end = time.time() + 40
    while time.time() < end:
        media = api("GET", "/api/media/status")[1]
        said += media
        found, up = processes()
        leaks += found
        reader = reader or up
        feed = [i for i in (json.loads(media or b"{}").get("inputs") or []) if str(i.get("id", i.get("input"))) == str(camera)]
        state = feed[0].get("state", "?") if feed else "?"
        if state == "playing" and reader:
            break
        time.sleep(0.05)
    # The server writes its line a moment after the daemon has its first picture.
    served, end = False, time.time() + 5
    while not served and time.time() < end:
        served = "is reading from path 'live'" in open(f"{WORK}/mtx.log").read()
        time.sleep(0.05)
    check("the daemon plays the protected camera", state == "playing" and served, f"state={state} served={served} {'' if state == 'playing' else media[:600]}")
    status = json.loads(api("GET", "/api/status")[1])
    other = [i["id"] for i in status["inputs"] if i["id"] not in (status["desired_program"], status["desired_preview"])][0]
    codes = []
    for n, target in enumerate((camera, other, camera)):
        code, answer = api("POST", "/api/switch/preview", {"input": target, "idempotency_key": f"secret-{n}"})
        said += answer
        codes.append(code)
    # On a busy machine a command can be carried out after its answer.
    end = time.time() + 10
    while json.loads(api("GET", "/api/status")[1])["revision"] == status["revision"] and time.time() < end:
        time.sleep(0.05)
    said += api("GET", "/api/status")[1] + api("GET", "/api/status", token=VIEWER)[1] + api("GET", "/api/media/status", token=VIEWER)[1]
    moved = json.loads(api("GET", "/api/status")[1])["revision"] - status["revision"]
    env = {"PATH": os.environ["PATH"], "HOME": home, "FREEMIX_CONTROL_TOKEN": OPERATOR}
    bundle = f"{WORK}/support.zip"
    made = subprocess.run([f"{BIN}/freemix-cli", "support-bundle", bundle, "--control", f"127.0.0.1:{control}"], env=env, capture_output=True)
    said += made.stdout + made.stderr
    leaks += processes()[0]
    check("no command line or environment shows the login", reader and not leaks, f"reader seen={reader} {leaks[:3]}")
    check("no status or answer shows it", len(said) > 500 and not inside(said), f"{len(said)} bytes")
    packed = b"".join(zipfile.ZipFile(bundle).read(n) for n in zipfile.ZipFile(bundle).namelist()) if made.returncode == 0 else b""
    if b"makes no support bundles" in made.stderr:
        print("SKIPPED the support bundle: this daemon makes none", flush=True)
    else:
        check("no support bundle shows it", len(packed) > 100 and not inside(packed), f"exit={made.returncode} {len(packed)} bytes {made.stderr[-200:] if made.returncode else ''}")
    daemon.kill()
    daemon.wait()
    leaks, count = files(show)
    check("no project file or journal shows it after a crash", moved >= 1 and count >= 2 and not leaks, f"{moved} changes after the answers {codes}, {count} files {leaks}")
    # The same again with a wrong login: what FFmpeg says about it may repeat an address.
    with open(f"{WORK}/vault/gate.json", "w") as f:
        json.dump({"version": 1, "address": "rtsp://127.0.0.1:8554", "user": USER, "password": "PLANTEDwrong"}, f)
    daemon = start("--native-media", "--allow-network-input", str(camera), "--network-secret", f"gate={WORK}/vault/gate.json")
    time.sleep(8)
    media = api("GET", "/api/media/status")[1]
    check("a refused login is reported without it", re.search(rb"(?i)denied|refused|login|credential", media) is not None and not inside(media), "" if b"enied" in media else media[:600])
    daemon.send_signal(signal.SIGTERM)
    check("the daemon stops", daemon.wait(60) == 0)
    leaks, count = files(show, home, log)
    check("no log, project, journal or state file shows it at the end", not leaks, f"{count} files {leaks}")
finally:
    if daemon and daemon.poll() is None:
        daemon.kill()
    sender.stop()
    mtx.kill()
print(f"url_secret_daemon: {len(failed)} failed")
sys.exit(1 if failed else 0)
