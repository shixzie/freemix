"""Plays a realistic show on a real daemon for SOAK_SECONDS and writes down what happened. See soak_show.sh.

Everything goes through public control paths: `freemix-cli remote`, `agent call`, Code Mode and the HTTP API.
Leaves in the directory: samples.jsonl, events.jsonl, received.jsonl, the recordings, and state.json for the judge."""
import glob, json, os, random, re, secrets, shutil, signal, socket, subprocess, sys, threading, time, urllib.error, urllib.request

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from soak_media import FPS, LENGTH, codes, make_clip
from url_lib import FF, Sender, server

BIN, WORK, SECONDS = sys.argv[1], sys.argv[2], int(sys.argv[3])
SEED = int(os.environ.get("SOAK_SEED", "20261224"))
WIDE, HIGH = map(int, os.environ.get("SOAK_SIZE", "1280x720").split("x"))
# "fades" is a show of little but long crossfades: the dearest moment of a tick, over and over.
FADES = os.environ.get("SOAK_SHOW", "") == "fades"
# Times the daemon is ended in the middle of the show and started again with the same command: SIGTERM, SIGKILL, and so on.
RESTARTS = int(os.environ.get("SOAK_RESTARTS", "0"))
FLOOR = float(os.environ.get("SOAK_DISK_FLOOR_GIB", "15"))
# In a short run the rarer things happen more often, so that each happens at all.
PACE = min(1.0, max(0.3, SECONDS / 3600))
# Replay keeps plain pictures of two cameras: the last five minutes, and for good some 32 s around every captured event.
REPLAY_MIB = max(4096, int(WIDE * HIGH * 1.5 * FPS * 2 * (330 + (SECONDS / 200 / PACE + 2) * 32)) >> 20)
SHOW, HOME = WORK + "/show.freemix", WORK + "/home"
ADMIN, OPERATOR, VIEWER, HLS = (secrets.token_hex(32) for _ in range(4))
LOGIN = {"version": 1, "address": "rtsp://127.0.0.1:8554", "user": "camera", "password": "Pl@y+0nly"}
CAMERA_FILE = os.environ.get("SOAK_CAMERA") == "file"
PROGRAM_FILES, NETWORK = [10, 11], [12, 13, 14, 15]
TITLE, LIST, STINGER, DECK_A, DECK_B, MOVIES = 16, 17, 18, 20, 21, [22, 23]
MTX = """
logLevel: info
rtspTransports: [tcp]
rtspAddress: 127.0.0.1:8554
rtmpAddress: 127.0.0.1:1935
hls: no
srt: no
webrtc: no
moq: no
authInternalUsers:
  - user: any
    ips: ['127.0.0.1']
    permissions: [{action: publish}, {action: read, path: flaky}, {action: read, path: stalling}, {action: read, path: out/air}]
  - user: camera
    pass: 'Pl@y+0nly'
    permissions: [{action: read, path: camera}]
paths:
  all_others:
"""
events, lock = open(WORK + "/events.jsonl", "a", buffering=1), threading.Lock()
began = time.time()
stopping = threading.Event()
# The daemon that runs now. Whoever talks to it at a time of their own holds `calm`, and so does a restart.
live, calm, legs = {"p": None, "busy": False}, threading.RLock(), []


def note(kind, **more):
    with lock:
        events.write(json.dumps(dict(at=round(time.time(), 3), kind=kind, **more)) + "\n")


def ports(n):
    held = [socket.socket() for _ in range(n)]
    for s in held:
        s.bind(("127.0.0.1", 0))
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


HTTP, CONTROL, SRT_IN, SRT_OUT, HLS_PORT = ports(5)


# ------------------------------------------------------------------ the show

def build():
    subprocess.run([BIN + "/freemix-cli", "new", SHOW, "--name", "Soak"], check=True, stdout=subprocess.DEVNULL)
    clips = SHOW + "/assets/clips"
    os.makedirs(clips, exist_ok=True)
    os.makedirs(WORK + "/send", exist_ok=True)
    jobs = [(clips + "/a.mp4", 10, 7680), (clips + "/b.mp4", 11, 7680), (clips + "/l1.mp4", 31, 450), (clips + "/l2.mp4", 32, 600), (clips + "/l3.mp4", 33, 750),
            (clips + "/m1.mp4", 22, 360), (clips + "/m2.mp4", 23, 300)] + [("%s/send/%d.mp4" % (WORK, i), i, 7680) for i in NETWORK]
    todo = [threading.Thread(target=make_clip, args=j) for j in jobs]
    [t.start() for t in todo]
    [t.join() for t in todo]
    # Closes from the left, covers everything for 10 frames and opens again. 45 frames.
    subprocess.run(FF + ["-f", "lavfi", "-i", "color=c=0x203080:s=1280x720:r=30:d=1.5,format=yuva444p10le,geq=lum='lum(X,Y)':cb='cb(X,Y)':cr='cr(X,Y)':a='1023*if(lt(N,17),lt(X,W*N/17),if(lt(N,28),1,gte(X,W*(N-28)/17)))'",
                         "-f", "lavfi", "-i", "sine=frequency=220:sample_rate=48000:duration=1.5", "-c:v", "prores_ks", "-profile:v", "4444", "-c:a", "pcm_s16le", clips + "/stinger.mov"], check=True)
    with open(SHOW + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": WIDE, "height": HIGH}, rate={"num": FPS, "den": 1})
    row, strip = p["inputs"][0], p["input_audio_strips"][0]

    def add(number, name, kind):
        p["inputs"].append(dict(json.loads(json.dumps(row)), id={"value": number}, name=name, kind=kind))
        p["input_audio_strips"].append(dict(json.loads(json.dumps(strip)), input={"value": number}))

    def media(name, end="Loop"):
        return {"Media": {"asset_uri": "asset://clips/" + name, "playback": {"end_action": end}}}

    def network(url, **more):
        return {"NetworkStream": {"config": dict({"url": url, "reconnect_attempts": 1000, "reconnect_delay_ms": 500, "timeout_ms": 5000}, **more)}}

    add(10, "File A", media("a.mp4"))
    add(11, "File B", media("b.mp4"))
    add(12, "SRT contribution", network("srt://127.0.0.1:%d" % SRT_IN, mode="Listener"))
    if CAMERA_FILE:
        shutil.copy(WORK + "/send/13.mp4", clips + "/camera.mp4")
    add(13, "Gate camera", media("camera.mp4") if CAMERA_FILE else network("rtsp://127.0.0.1:8554/camera", transport="RtspTcp", credential="gate"))
    add(14, "Flaky feed", network("rtmp://127.0.0.1:1935/flaky"))
    add(15, "Stalling feed", network("rtsp://127.0.0.1:8554/stalling", transport="RtspTcp"))
    add(LIST, "Reel", media("l1.mp4", "Stop"))
    add(STINGER, "Stinger", media("stinger.mov", "Hold"))
    add(DECK_A, "Replay A", "Replay")
    add(DECK_B, "Replay B", "Replay")
    add(22, "Movie 1", media("m1.mp4", "Hold"))
    add(23, "Movie 2", media("m2.mp4", "Hold"))
    p["media_lists"] = [{"input": {"value": LIST}, "list": {"items": [{"id": i, "asset_uri": "asset://clips/l%d.mp4" % i, "title": None, "mark_in": 0, "mark_out": None} for i in (1, 2, 3)],
                        "options": {"auto_next": True, "auto_first": False, "loop_list": True, "shuffle_seed": None, "transition": {"kind": "Cut", "duration_frames": 15}}, "active": 1, "cycle": 0}}]
    p["automix"].update(enabled=True, master_afv=True)
    p["main_mix"] = {"desired_program": {"value": 10}, "desired_preview": {"value": 11}}
    p["replay"].update(sources=[{"value": 12}, {"value": 13}], retention_seconds=300)

    def target(number, name, protocol, endpoint, **more):
        return dict({"id": number, "name": name, "protocol": protocol, "endpoint": endpoint, "backup_endpoint": None, "key": None, "output": {"value": 1}, "startup": "ReconcileDesiredState",
                     "running": True, "video_bitrate_kbps": 2000, "reconnect_delay_ms": 500, "reconnect_attempts": 10000, "srt_latency_ms": None, "srt_passphrase": None}, **more)

    p["stream_targets"] = [target(1, "SRT out", "Srt", "srt://127.0.0.1:%d" % SRT_OUT, srt_latency_ms=200, key="program"), target(2, "HLS out", "Hls", "hls://%s/hls" % WORK),
                           target(3, "RTMP out", "Rtmp", "rtmp://127.0.0.1:1935/out", key="air")]
    with open(SHOW + "/project.json", "w") as f:
        json.dump(whole, f)
    os.makedirs(WORK + "/vault", 0o700, exist_ok=True)
    with open(WORK + "/vault/gate.json", "w") as f:
        json.dump(LOGIN, f)
    os.chmod(WORK + "/vault/gate.json", 0o600)
    for d in ("rec", "replay", "exports", "got", "home"):
        os.makedirs("%s/%s" % (WORK, d), exist_ok=True)


def daemon(log, *more):
    env = {"PATH": os.environ["PATH"], "HOME": HOME, "FREEMIX_OPERATOR_TOKEN": OPERATOR, "FREEMIX_VIEWER_TOKEN": VIEWER, "FREEMIX_ADMIN_TOKEN": ADMIN, "FREEMIXD_HLS_TOKEN": HLS}
    p = subprocess.Popen([BIN + "/freemixd", "serve", SHOW, "--native-media", "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % CONTROL, *more],
                         stdin=subprocess.DEVNULL, stdout=open(log, "a"), stderr=subprocess.STDOUT, env=env, cwd=WORK)
    end = time.time() + 90
    while time.time() < end:
        if p.poll() is not None:
            break
        if api("/api/status"):
            return p
        time.sleep(0.1)
    p.kill()
    raise SystemExit("the daemon did not start:\n" + open(log).read()[-3000:])


def settled(want=90):
    """Seconds until every output runs and every healthy input plays, or None."""
    at = time.time()
    while time.time() - at < want:
        now = api("/api/media/status") or {}
        outs = {(d["kind"], d["id"]): d["state"] for d in now.get("destinations", [])}
        ins = {f["input"]: f["state"] for f in now.get("inputs", [])}
        if all(outs.get(("stream", n)) == "live" for n in (1, 2, 3)) and outs.get(("recorder", 1)) == "recording" and all(ins.get(n) == "playing" for n in (10, 11, 12, 13)):
            return round(time.time() - at, 1)
        time.sleep(0.25)
    return None


def leg(how, **more):
    legs.append(dict(how=how, log="daemon.log" if not legs else "daemon-%d.log" % (len(legs) + 1), **more))
    return legs[-1]


def restart():
    """Ends the daemon in the middle of everything and starts it again with the very same command."""
    how = "SIGTERM" if len(legs) % 2 else "SIGKILL"
    with calm:
        old, before = live["p"], api("/api/status") or {}
        accepted = next((d["accepted"] for d in (api("/api/media/status") or {}).get("destinations", []) if d["kind"] == "recorder" and d["id"] == 1), 0)
        below = [pid for pid in tree(old.pid) if pid != old.pid]
        live["busy"] = True
        note("restart", how=how)
        at = time.time()
        legs[-1].update(until=at, accepted=accepted)
        old.send_signal(signal.SIGTERM if how == "SIGTERM" else signal.SIGKILL)
        try:
            code = old.wait(90)
        except subprocess.TimeoutExpired:
            old.kill()
            code = "hung"
        ended = time.time()
        now = leg(how, code=code, ending=round(ended - at, 1))
        time.sleep(1)
        now["left"] = [pid for pid in below if usage(pid) is not None and not usage(pid).get("zombie")]
        live["p"] = daemon(WORK + "/" + now["log"], *full_options())
        now.update(since=time.time(), answers=round(time.time() - ended - 1, 1))
        after = api("/api/status") or {}
        now["kept"] = [[s.get(k) for k in ("revision", "desired_program", "desired_preview")] for s in (before, after)]
        live["busy"] = False
        # A recording is not taken up by itself after every kind of end.
        rec, until = [], time.time() + 5
        while not rec and time.time() < until:
            rec = [d for d in (api("/api/media/status") or {}).get("destinations", []) if d["kind"] == "recorder" and d["id"] == 1 and d["state"] == "recording"]
            time.sleep(0.1)
        now["recorder_by_itself"] = bool(rec)
        if not rec:
            remote("record", "start", 1, "--wait", "--timeout-ms", "20000")
        now["settled"] = settled()
        note("restarted", how=how, seconds=now["settled"])


def hls_ready():
    ask_for = urllib.request.Request("http://127.0.0.1:%d/v1/hls/2/index.m3u8" % HLS_PORT, headers={"Authorization": "Bearer " + HLS})
    try:
        with urllib.request.urlopen(ask_for, timeout=2) as r:
            return r.status == 200
    except OSError:
        return False


def full_options():
    camera = [] if CAMERA_FILE else ["--allow-network-input", "13", "--network-secret", "gate=%s/vault/gate.json" % WORK]
    return ["--record-program", WORK + "/rec/whole.mp4", "--record-program-2", WORK + "/rec/part.mp4", "--record-bitrate-kbps", "2500", "--record-bitrate-kbps-2", "2000",
            "--allow-stream", "1", "--allow-stream", "2", "--allow-stream", "3", "--hls-listen", "127.0.0.1:%d" % HLS_PORT,
            "--allow-network-input", "14", "--allow-network-input", "15",
            "--srt-input", "12=listener:127.0.0.1:%d" % SRT_IN, "--srt-output", "1=caller:127.0.0.1:%d" % SRT_OUT,
            "--allow-replay", "12", "--allow-replay", "13", "--replay-dir", WORK + "/replay", "--replay-export-dir", WORK + "/exports", "--replay-max-mib", str(REPLAY_MIB)] + camera


# ------------------------------------------------------------------ its controls

def api(path):
    ask = urllib.request.Request("http://127.0.0.1:%d%s" % (HTTP, path), headers={"Authorization": "Bearer " + OPERATOR})
    try:
        with urllib.request.urlopen(ask, timeout=5) as r:
            return json.load(r)
    except (OSError, ValueError):
        return None


def cli(*words, stdin=None):
    env = {"PATH": os.environ["PATH"], "HOME": HOME, "FREEMIX_CONTROL_TOKEN": ADMIN}
    try:
        r = subprocess.run([BIN + "/freemix-cli", *map(str, words)], input=stdin, stdin=subprocess.DEVNULL if stdin is None else None, capture_output=True, text=True, env=env, timeout=30)
        return r.returncode, r.stdout, r.stderr
    except subprocess.TimeoutExpired:
        return 124, "", "no answer in 30 s"


def remote(*words, quiet=False):
    code, out, err = cli("remote", "127.0.0.1:%d" % CONTROL, *words)
    if not quiet:
        note("remote", words=" ".join(map(str, words)), code=code, error=(err or out)[-240:] if code else "")
    return out if code == 0 else None


serial = 0


def ask(method, **values):
    code, out, err = cli("agent", "call", method, json.dumps(values), "--control", "127.0.0.1:%d" % CONTROL, "--project", PROJECT, "--grant", "graphics-read")
    return json.loads(out) if code == 0 else None


def act(grant, method, **values):
    """One change by an agent. A revision that moved between the read and the write is read again, as the contract says."""
    global serial
    error = ""
    for attempt in range(4):
        now = ask("show.get")
        if now is None:
            error = "show.get failed"
            continue
        serial += 1
        body = dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey="soak-%d" % serial)
        code, out, err = cli("agent", "call", method, json.dumps(body), "--control", "127.0.0.1:%d" % CONTROL, "--project", PROJECT, "--grant", grant)
        if code == 0:
            note("agent", method=method, values=values, code=0, tries=attempt + 1)
            return json.loads(out)
        error = (err or out)[-300:]
        if "revision_conflict" not in error:
            break
    note("agent", method=method, values=values, code=1, error=error)
    return None


def program(source):
    """Code Mode: read, change preview, then take, in one go."""
    global serial
    serial += 1
    code, out, err = cli("code", "--control", "127.0.0.1:%d" % CONTROL, "--project", PROJECT, "--grant", "switch", "--eval", source.replace("KEY", "soak-code-%d" % serial))
    note("code", code=code, error=(err or out)[-300:] if code else "")
    return code == 0


# ------------------------------------------------------------------ the operator

def home(to=10):
    """Back to a file, unless it is on air already: the show refuses to preview what is on Program."""
    now = ask("show.get")
    if now and str(now.get("desiredProgram")) == str(to):
        return True
    return arm(to) and act("switch", "switcher.cut")


def arm(to):
    """Puts an input on Preview. A preview that is there already would be refused as no change."""
    now = ask("show.get")
    if now and str(now.get("desiredPreview")) == str(to):
        return True
    return act("switch", "switcher.preview", input=str(to))


class Operator:
    def __init__(self, dice):
        self.dice, self.on_air, self.titled, self.count, self.moment = dice, 10, False, 0, 0

    def pick(self):
        # Files are on air most of the time: their counters must never jump.
        pool = PROGRAM_FILES * 4 + NETWORK + [LIST]
        return self.dice.choice([i for i in pool if i != self.on_air])

    def cut(self):
        to = self.pick()
        now = ask("show.get") if self.dice.random() < 0.3 else None
        if now and str(now.get("desiredPreview")) != str(to):
            done = program("const s = await tools.show.get({}); const a = await tools.switcher.preview({ input: \"%d\", project: s.project, log: s.log, revision: s.revision, retryKey: \"KEYa\" }); "
                           "const b = await tools.switcher.cut({ project: s.project, log: s.log, revision: a.revision, retryKey: \"KEYb\" }); return b.revision;" % to)
        else:
            done = arm(to) and act("switch", "switcher.cut")
        if done:
            self.on_air = to

    def fade(self):
        to = self.pick()
        if arm(to) and act("switch", "switcher.transition", effect="fade" if FADES else self.dice.choice(["fade", "fade", "wipe", "slide"]), frames=45 if FADES else self.dice.choice([15, 30, 45])):
            self.on_air = to
            time.sleep(1.6)

    def stinger(self):
        to = self.pick()
        if arm(to) and act("switch", "switcher.stinger", slot=1, frames=45):
            self.on_air = to
            time.sleep(1.8)

    def overlay(self):
        if self.titled:
            done = act("switch", "overlays.clear", channel=1)
        else:
            done = act("switch", "overlays.take", input=str(TITLE), channel=1)
        if done:
            self.titled = not self.titled

    def text(self):
        self.count += 1
        t = ask("titles.get", title=str(TITLE))
        if t is None:
            return note("agent", method="titles.get", code=1, error="no answer")
        rows = [f for f in t.get("fields", t.get("items", [])) if "text" in f]
        if rows:
            act("edit", "titles.setFields", title=str(TITLE), titleRevision=str(t["titleRevision"]), onAir=self.titled, fields=[{"field": rows[0].get("field", rows[0].get("id")), "text": "Guest %d" % self.count}])

    def ride(self):
        act("audio", "mixer.gain", input=str(self.dice.choice(PROGRAM_FILES + NETWORK)), gain_millidb=self.dice.randrange(-9000, 1, 500))

    def mute(self):
        who = self.dice.choice(PROGRAM_FILES + NETWORK)
        remote("mixer", "strip", who, "mute", "on")
        time.sleep(self.dice.uniform(1, 3))
        remote("mixer", "strip", who, "mute", "off")

    def next_item(self):
        act("media", "media.transport", input=str(LIST), action="next")

    def replay(self):
        if act("replay", "replay.markIn") is None:
            return
        time.sleep(6)
        act("replay", "replay.markOut")
        time.sleep(1.5)
        if act("replay", "replay.captureMarks", name="Moment") is None:
            # The agent hears only "conflict"; which camera has a hole is in the status.
            return note("replay", status=ask("replay.status"))
        rows = []
        for _ in range(10):
            time.sleep(0.5)
            page = ask("replay.events", limit=64) or {}
            rows = [r for r in page.get("events", []) if int(r["event"]) > self.moment]
            if rows:
                break
        if not rows:
            return note("operator", code=1, error="no replay event after the marks")
        self.moment = int(rows[-1]["event"])
        event, back = str(self.moment), self.on_air
        if act("replay", "replay.cue", deck=str(DECK_A), event=event, angle=str(self.dice.choice([12, 13]))) is None:
            return
        time.sleep(1)
        if arm(DECK_A) and act("switch", "switcher.cut"):
            act("replay", "replay.play", deck=str(DECK_A), speed=self.dice.choice([50, 100]))
            time.sleep(6)
            home(back)

    def playlist(self):
        if remote("playlist", "start") is None:
            return
        time.sleep(8)
        act("automation", "playlist.run", action="next")
        time.sleep(14)
        remote("playlist", "stop")
        home()
        self.on_air = 10

    def rest(self):
        """Every output once: stop, start and retry the RTMP one."""
        if remote("outputs", "stop", "stream:3", "--wait", "--timeout-ms", "15000") is not None:
            time.sleep(4)
            remote("outputs", "start", "stream:3", "--wait", "--timeout-ms", "15000")
            time.sleep(4)
            remote("outputs", "retry", "stream:3")

    def play(self, until):
        plain = [(self.cut, 5 if FADES else 38), (self.fade, 80 if FADES else 18), (self.stinger, 0 if FADES else 8), (self.overlay, 12), (self.text, 8), (self.ride, 8), (self.mute, 3), (self.next_item, 5)]
        now = time.time()
        rare = {self.replay: (now + 60 * PACE, 200 * PACE), self.playlist: (now + 150 * PACE, 420 * PACE), self.rest: (now + 100 * PACE, 540 * PACE)}
        while time.time() < until and not stopping.is_set():
            for what, (due, every) in list(rare.items()):
                if time.time() >= due and until - time.time() > 45:
                    note("begin", what=what.__name__)
                    what()
                    rare[what] = (time.time() + every, every)
            if len(legs) <= RESTARTS and time.time() > began_show + SECONDS * len(legs) / (RESTARTS + 1):
                restart()
            self.dice.choices([w for w, _ in plain], [n for _, n in plain])[0]()
            time.sleep(self.dice.uniform(1.5, 6))


# ------------------------------------------------------------------ what is written down

def tree(root):
    """pid -> (parent, name of what it does) for the daemon and all below it."""
    parents, words = {}, {}
    for n in os.listdir("/proc"):
        if n.isdigit():
            try:
                parents[int(n)] = int(open("/proc/%s/stat" % n).read().rsplit(")", 1)[1].split()[1])
            except (OSError, IndexError):
                pass
    out, more = {root: "daemon"}, True
    while more:
        more = False
        for pid, parent in parents.items():
            if parent in out and pid not in out:
                try:
                    line = open("/proc/%d/cmdline" % pid, "rb").read().replace(b"\0", b" ").decode(errors="replace")
                except OSError:
                    line = ""
                out[pid] = os.path.basename(line.split(" ")[0]) if line else "?"
                more = True
    return out


def usage(pid):
    try:
        status = open("/proc/%d/status" % pid).read()
        stat = open("/proc/%d/stat" % pid).read().rsplit(")", 1)[1].split()
        if stat[0] == "Z":
            return {"zombie": 1, "name": status.split("\n")[0].split("\t")[-1]}
        return {"rss": int(re.search(r"VmRSS:\s+(\d+)", status)[1]), "threads": int(re.search(r"Threads:\s+(\d+)", status)[1]), "fds": len(os.listdir("/proc/%d/fd" % pid)),
                "cpu": (int(stat[11]) + int(stat[12])) / os.sysconf("SC_CLK_TCK")}
    except (OSError, TypeError, IndexError):
        return None


def size(path):
    total = 0
    for where, _, names in os.walk(path):
        for n in names:
            try:
                total += os.lstat(os.path.join(where, n)).st_size
            except OSError:
                pass
    return total


def sampler():
    out, known = open(WORK + "/samples.jsonl", "a", buffering=1), open(WORK + "/children.jsonl", "a", buffering=1)
    met = set()
    due = time.time()
    while not stopping.is_set():
        if live["busy"]:
            stopping.wait(1)
            continue
        root = live["p"].pid
        row = {"at": time.time(), "leg": len(legs) - 1, "children": {}, "kinds": {}}
        for pid, name in tree(root).items():
            got = usage(pid)
            if got is None:
                continue
            if pid == root:
                row["daemon"] = got
            else:
                row["children"][str(pid)] = got
                if pid not in met:
                    met.add(pid)
                    try:
                        # No secret is on a command line: that is another test's business.
                        words = open("/proc/%d/cmdline" % pid, "rb").read().replace(b"\0", b" ").decode(errors="replace")
                    except OSError:
                        words = ""
                    known.write(json.dumps([round(row["at"], 1), pid, words[:1500]]) + "\n")
                row["kinds"][name] = row["kinds"].get(name, 0) + 1
        row["media"] = api("/api/media/status")
        row["stats"] = ask("stats.get")
        row["replay"] = ask("replay.status")
        row["bundle"] = {n: os.path.getsize(p) for p in glob.glob(SHOW + "/**/*", recursive=True) if os.path.isfile(p) and "/assets/" not in p for n in [os.path.relpath(p, SHOW)] if os.path.exists(p)}
        row["free_gib"] = shutil.disk_usage(WORK).free / 2 ** 30
        row["replay_mib"] = size(WORK + "/replay") / 2 ** 20
        row["load"] = os.getloadavg()[0]
        # One that spans a restart belongs to neither launch.
        if root == live["p"].pid and not live["busy"]:
            out.write(json.dumps(row) + "\n")
        if row["free_gib"] < FLOOR:
            note("floor", free_gib=row["free_gib"])
            stopping.set()
        due += 10
        stopping.wait(max(0.1, due - time.time()))


def clock():
    """Twice a second: which frame the show is at. A gap in it is a stall of the show or of its answers."""
    out = open(WORK + "/clock.jsonl", "a", buffering=1)
    while not stopping.is_set():
        number = len(legs) - 1
        a = time.time()
        got = api("/api/media/status")
        b = time.time()
        show = api("/api/status")
        out.write(json.dumps([round(a, 4), round(b, 4), got["frame"] if got else None, show["desired_program"] if show else None,
                              {str(f["input"]): f["underruns"] for f in got["inputs"]} if got else {}, number]) + "\n")
        time.sleep(0.5)


class Receiver(threading.Thread):
    """An FFmpeg that stores a stream in pieces of a minute. Each finished piece is measured and deleted."""

    def __init__(self, name, args):
        super().__init__(daemon=True)
        self.name, self.args, self.starts, self.last, self.over = name, args, 0, None, False
        self.start()

    def run(self):
        threading.Thread(target=self.measure, daemon=True).start()
        while not self.over:
            self.starts += 1
            note("receiver", name=self.name, start=self.starts)
            self.child = subprocess.Popen(FF + self.args + ["-c", "copy", "-f", "segment", "-segment_time", "60", "-segment_format", "mpegts", "-segment_list", "%s/got/%s-%d.txt" % (WORK, self.name, self.starts),
                                                            "%s/got/%s-%d-%%05d.ts" % (WORK, self.name, self.starts)], stdout=subprocess.DEVNULL, stderr=open("%s/got/%s.log" % (WORK, self.name), "a"))
            self.child.wait()
            time.sleep(0.5)

    def stop(self):
        self.over = True
        if self.child.poll() is None:
            time.sleep(3)
        self.child.send_signal(signal.SIGINT)
        try:
            self.child.wait(10)
        except subprocess.TimeoutExpired:
            self.child.kill()
        self.look()

    def measure(self):
        while not self.over:
            self.look()
            time.sleep(5)

    def look(self):
        with lock_received:
            for listing in sorted(glob.glob("%s/got/%s-*.txt" % (WORK, self.name))):
                for piece in open(listing).read().split():
                    path = "%s/got/%s" % (WORK, piece)
                    if os.path.exists(path):
                        received.write(json.dumps(self.piece(path, listing)) + "\n")
                        os.remove(path)

    def piece(self, path, listing):
        times = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "packet=stream_index,pts_time", "-of", "csv=p=0", path], capture_output=True, text=True)
        out = {"name": self.name, "piece": os.path.basename(path), "at": time.time(), "gaps": [], "packets": {}}
        for line in times.stdout.split():
            index, _, at = line.strip(",").partition(",")
            if at in ("", "N/A"):
                continue
            out["packets"].setdefault(index, []).append(float(at))
        for index, all_times in out["packets"].items():
            all_times.sort()
            key = (listing, index)
            chain = ([self.ends[key]] if key in self.ends else []) + all_times
            step = 1 / FPS if index == "0" else 1024 / 48000
            out["gaps"] += [[index, round(a, 3), round((b - a) * 1000, 1)] for a, b in zip(chain, chain[1:]) if abs(b - a - step) > 0.004]
            self.ends[key] = all_times[-1]
            out["until"] = max(out.get("until", 0), all_times[-1])
            out["packets"][index] = len(all_times)
        try:
            seen = codes(path)
            out["pictures"], out["unread"], out["error"] = len(seen), seen.count(None), ""
            pairs = [(a, b) for a, b in zip(seen, seen[1:]) if a and b and a[0] == b[0] and a[0] in PROGRAM_FILES]
            out["file"] = len(pairs)
            out["again"] = sum(a[1] == b[1] for a, b in pairs)
            out["jumps"] = sum(b[1] not in (a[1], (a[1] + 1) % LENGTH) for a, b in pairs)
        except RuntimeError as why:
            out["error"] = str(why)
        return out

    ends = {}


received, lock_received = open(WORK + "/received.jsonl", "a", buffering=1), threading.Lock()


def trouble(flaky, stalling):
    """The sender that dies and the one that freezes."""
    dice = random.Random(SEED + 1)
    due = [time.time() + 90 * PACE, time.time() + 160 * PACE]
    # The last trouble ends well before the show does, so that everything can be back by then.
    while not stopping.wait(1) and began_show + SECONDS - time.time() > 60:
        if time.time() > due[0]:
            note("sender", name="flaky", what="killed")
            flaky.hold(True)
            stopping.wait(dice.uniform(3, 12))
            flaky.hold(False)
            note("sender", name="flaky", what="started")
            due[0] = time.time() + dice.uniform(150, 260) * PACE
        if time.time() > due[1]:
            note("sender", name="stalling", what="stopped")
            stalling.signal(signal.SIGSTOP)
            stopping.wait(dice.uniform(8, 20))
            stalling.signal(signal.SIGCONT)
            note("sender", name="stalling", what="continued")
            due[1] = time.time() + dice.uniform(200, 320) * PACE


def recorder():
    """The second recorder: one file after another."""
    every = 1200 if SECONDS >= 3000 else SECONDS / 3.5
    remote("record", "start", 2, "--wait", "--timeout-ms", "20000")
    due = time.time() + every
    while not stopping.wait(1):
        if time.time() > due and began_show + SECONDS - time.time() > 30:
            with calm:
                remote("record", "stop", 2, "--wait", "--timeout-ms", "30000")
                remote("record", "start", 2, "--wait", "--timeout-ms", "20000")
            due = time.time() + every


# ------------------------------------------------------------------ one run

def main():
    global PROJECT, began_show
    build()
    state = {"began": began, "seconds": SECONDS, "seed": SEED, "size": "%dx%d" % (WIDE, HIGH), "pace": PACE, "show_kind": "fades" if FADES else "mixed", "build": os.environ.get("SOAK_LABEL") or os.environ.get("SOAK_BUILD", "freemixd")}
    mtx = server(WORK, MTX)
    log = open(WORK + "/senders.log", "a")
    play = FF + ["-re", "-stream_loop", "-1"]

    def rtmp(n, path):
        return Sender(play + ["-i", "%s/send/%d.mp4" % (WORK, n), "-c", "copy", "-f", "flv", "rtmp://127.0.0.1:1935/" + path], log)

    senders = [Sender(play + ["-i", WORK + "/send/12.mp4", "-c", "copy", "-f", "mpegts", "srt://127.0.0.1:%d?mode=caller&latency=200000&connect_timeout=5000" % SRT_IN], log),
               rtmp(13, "camera"), rtmp(14, "flaky"), rtmp(15, "stalling")]
    takers = [Receiver("srt", ["-i", "srt://127.0.0.1:%d?mode=listener&latency=200000" % SRT_OUT])]
    time.sleep(2)
    p, code = None, None
    try:
        p = daemon(WORK + "/daemon.log", *full_options())
        live["p"] = p
        leg("start", since=time.time())
        PROJECT = "?"
        first = json.loads(cli("agent", "call", "show.get", "{}", "--control", "127.0.0.1:%d" % CONTROL)[1])
        PROJECT = first["project"]
        act("edit", "designs.create", title=str(TITLE), name="Lower third", preset="lower_third", width=WIDE, height=HIGH)
        remote("stinger", "configure", 1, STINGER, "true", 22, "mix-with-program", "cut")
        remote("playlist", "set", "all", "1:22:360:cut:media", "2:23:300:fade:10:media", "3:10:150:cut", "4:22:360:cut:media")
        remote("record", "start", 1, "--wait", "--timeout-ms", "20000")
        began_show = state["show"] = time.time()
        while time.time() < began_show + 30 and not hls_ready():
            time.sleep(0.2)
        takers.append(Receiver("hls", ["-headers", "Authorization: Bearer %s\r\n" % HLS, "-live_start_index", "0", "-i", "http://127.0.0.1:%d/v1/hls/2/index.m3u8" % HLS_PORT]))
        with open(WORK + "/state.json", "w") as f:
            json.dump(state, f)
        workers = [threading.Thread(target=t, args=a, daemon=True) for t, a in ((sampler, ()), (clock, ()), (trouble, (senders[2], senders[3])), (recorder, ()))]
        [w.start() for w in workers]

        def watch():
            while not stopping.wait(1):
                if not live["busy"] and live["p"].poll() is not None and not live["busy"]:
                    note("daemon", what="ended by itself", code=live["p"].poll())
                    stopping.set()
        threading.Thread(target=watch, daemon=True).start()
        operator = Operator(random.Random(SEED))
        operator.play(began_show + SECONDS)
        p = live["p"]
        # Home position, then everything in order.
        home()
        time.sleep(3)
        stopping.set()
        [w.join(40) for w in workers]
        remote("record", "stop", 2, "--wait", "--timeout-ms", "30000")
        legs[-1]["until"] = time.time()
        state["legs"] = legs
        state["last"] = {"media": api("/api/media/status"), "status": api("/api/status")}
        state["descendants"] = {str(k): v for k, v in tree(p.pid).items()}
        state["alive"] = p.poll() is None
        for t in takers:
            t.over = True
        p.send_signal(signal.SIGTERM)
        at = time.time()
        try:
            code = p.wait(90)
        except subprocess.TimeoutExpired:
            p.kill()
            code = "hung"
        state["stop_code"], state["stop_seconds"] = code, time.time() - at
        time.sleep(1)
        state["left"] = [[pid, name] for pid, name in state["descendants"].items() if usage(int(pid)) is not None]
        # The takers end by themselves with their streams, or are stopped here.
        time.sleep(2)
        [t.stop() for t in takers]
        options = full_options()
        try:
            again = daemon(WORK + "/same.log", *options)
            again.send_signal(signal.SIGTERM)
            again.wait(60)
        except SystemExit as why:
            state["same_command"] = str(why).strip().splitlines()[-1]
        if os.path.exists(WORK + "/hls"):
            os.rename(WORK + "/hls", WORK + "/hls-before")
        # Somebody has to take the SRT stream, or its encoder has nothing to finish.
        taker = subprocess.Popen(FF + ["-i", "srt://127.0.0.1:%d?mode=listener" % SRT_OUT, "-f", "null", "-"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        again = daemon(WORK + "/again.log", *options[options.index("--allow-stream"):])
        time.sleep(5)
        state["again"] = api("/api/status")
        again.send_signal(signal.SIGTERM)
        state["again_code"] = again.wait(60)
        taker.kill()
    except SystemExit as why:
        state["fatal"] = str(why)
    finally:
        stopping.set()
        for t in takers:
            t.over = True
            if t.child.poll() is None:
                t.child.kill()
        [s.stop() for s in senders]
        mtx.kill()
        state["legs"] = legs
        for q in (p, live["p"]):
            if q and q.poll() is None:
                q.kill()
        state["ended"] = time.time()
        with open(WORK + "/state.json", "w") as f:
            json.dump(state, f)


main()
