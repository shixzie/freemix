"""One round of srt_daemon.sh. Linux only."""
import json, os, secrets, signal, socket, subprocess, sys, threading, time, urllib.request
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from url_lib import udp_socket

DAEMON, WORK, MEDIAMTX = sys.argv[1:4]
TOKEN = secrets.token_hex(24)
GOOD, WRONG = "right-" + secrets.token_hex(8), "wrong-" + secrets.token_hex(8)
PUBLISH, REQUEST = "#!::r=cam1,m=publish", "#!::r=cam1,m=request"
FF = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error"]
bad, peers = [], []
os.makedirs(WORK + "/home", 0o700, exist_ok=True)


def check(name, ok, detail=""):
    print("  %s %s%s" % ("ok  " if ok else "FAIL", name, " | " + str(detail) if detail != "" else ""), flush=True)
    if not ok:
        bad.append(name)


def ports(n):
    held = [udp_socket() for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def tcp_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def run(args, out=None):
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out or subprocess.DEVNULL, stderr=open(WORK + "/peers.log", "a"))
    peers.append(p)
    return p


def end(*ps):
    for p in ps:
        if p.poll() is None:
            p.kill()
        p.wait()


def srt(port, mode, word=GOOD, key=0, **more):
    q = dict(mode=mode, passphrase=word, transtype="live", **more)
    if key:
        q["pbkeylen"] = key
    return "srt://127.0.0.1:%d?%s" % (port, "&".join("%s=%s" % x for x in q.items()))


def transmit(source, target, out=None):
    return run(["srt-live-transmit", "-q", source, target], out)


class Tap(threading.Thread):
    """Passes datagrams on and notes the AES key length that SRT's key message announces."""

    def __init__(self, listen, target):
        super().__init__(daemon=True)
        self.front, self.back, self.target, self.caller, self.keys = udp_socket(listen), udp_socket(), target, None, set()

    def run(self):
        import select
        while True:
            for s in select.select([self.front, self.back], [], [])[0]:
                try:
                    data, src = s.recvfrom(65536)
                except OSError:
                    continue
                at = data.find(b"\x12\x20\x29")
                # A control packet, and a key length that exists.
                if data[0] & 0x80 and at > 0 and len(data) > at + 15 and data[at + 15] in (4, 6, 8):
                    self.keys.add(data[at + 15] * 32)
                try:
                    if s is self.front:
                        self.caller = src
                        self.back.sendto(data, ("127.0.0.1", self.target))
                    elif self.caller:
                        self.front.sendto(data, self.caller)
                except OSError:
                    pass


def tap(target):
    t = Tap(0, target)
    t.start()
    return t, t.front.getsockname()[1]


class Watch(threading.Thread):
    """Searches the daemon's children for the secrets, many times a second."""

    def __init__(self, pid):
        super().__init__(daemon=True)
        self.root, self.seen, self.leaks, self.looks, self.on = pid, set(), set(), 0, True

    def run(self):
        words = [GOOD.encode(), WRONG.encode(), b"m=publish", b"m=request"]
        while self.on:
            parents = {}
            for name in filter(str.isdigit, os.listdir("/proc")):
                try:
                    with open("/proc/%s/stat" % name) as f:
                        parents[int(name)] = int(f.read().rsplit(")", 1)[1].split()[1])
                except (OSError, IndexError):
                    pass
            for pid in parents:
                up = pid
                while up in parents and up != self.root:
                    up = parents[up]
                if up != self.root:
                    continue
                for part in ("cmdline", "environ"):
                    try:
                        with open("/proc/%d/%s" % (pid, part), "rb") as f:
                            data = f.read()
                    except OSError:
                        continue
                    if part == "cmdline" and b"ffmpeg" in data and pid != self.root:
                        self.seen.add(pid)
                    if any(w in data for w in words):
                        self.leaks.add("%d/%s" % (pid, part))
            self.looks += 1
            time.sleep(0.03)


class Show:
    def __init__(self, name, change, options):
        self.dir, self.port = "%s/%s.freemix" % (WORK, name), tcp_port()
        env = dict(os.environ, HOME=WORK + "/home", FREEMIX_OPERATOR_TOKEN=TOKEN)
        subprocess.run([DAEMON, "serve", self.dir, "--port", str(tcp_port()), "--once"], env=env, check=True,
                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=30)
        with open(self.dir + "/project.json") as f:
            doc = json.load(f)
        ids = change(doc["project"])
        with open(self.dir + "/project.json", "w") as f:
            json.dump(doc, f)
        self.log = open("%s/%s.log" % (WORK, name), "w")
        self.p = subprocess.Popen([DAEMON, "serve", self.dir, "--port", str(self.port), "--native-media"] + options(ids), env=env,
                                  stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log)
        peers.append(self.p)  # a failed round must not leave it running
        self.ids = ids
        self.wait("the daemon", 40, lambda: self.media())

    def ask(self, path, body=None):
        q = urllib.request.Request("http://127.0.0.1:%d%s" % (self.port, path), data=json.dumps(body).encode() if body else None,
                                   headers={"Authorization": "Bearer " + TOKEN, "Content-Type": "application/json"})
        try:
            with urllib.request.urlopen(q, timeout=10) as r:
                return json.load(r)
        except urllib.error.HTTPError as e:
            raise RuntimeError("%s: %s %s" % (path, e, e.read(300).decode(errors="replace"))) from None

    def media(self):
        return self.ask("/api/media/status")

    def input(self, n):
        return next(i for i in self.media()["srt"]["inputs"] if i["input"] == self.ids[n])

    def output(self, target):
        return next(d for d in self.media()["destinations"] if d["kind"] == "stream" and d["id"] == target)

    def wait(self, what, seconds, ready):
        until = time.time() + seconds
        while time.time() < until:
            if self.p.poll() is not None:
                break
            try:
                if ready():
                    return True
            except OSError:
                pass
            time.sleep(0.1)
        check(what + " within %d s" % seconds, False, open(self.log.name).read()[-300:] if self.p.poll() is not None else "")
        return False

    def stop(self):
        self.p.send_signal(signal.SIGTERM)
        try:
            return self.p.wait(60)
        except subprocess.TimeoutExpired:
            self.p.kill()
            return "hung"


def network(url, mode, word=GOOD, stream=None):
    c = {"url": url, "mode": mode, "passphrase": word, "reconnect_attempts": 200, "reconnect_delay_ms": 200, "jitter_ms": 120}
    if stream:
        c["stream_id"] = stream
    return {"NetworkStream": {"config": c}}


def target(n, port, key, output):
    return {"id": n, "name": "S%d" % n, "protocol": "Srt", "endpoint": "srt://127.0.0.1:%d" % port, "backup_endpoint": None, "key": key,
            "output": output, "startup": "Stopped", "running": False, "video_bitrate_kbps": 1500, "reconnect_delay_ms": 200,
            "reconnect_attempts": 200, "srt_latency_ms": 120, "srt_passphrase": GOOD}


def number(x):
    return x["value"] if isinstance(x, dict) else x


def canvas(p, w, h, fps):
    p["settings"]["video"]["dims"] = {"width": w, "height": h}
    p["settings"]["frame_rate"] = p["settings"]["video"]["rate"] = {"num": fps, "den": 1}


def movie(name, codec, size, fps, seconds, *more):
    path = "%s/%s.ts" % (WORK, name)
    subprocess.run(FF + ["-f", "lavfi", "-i", "testsrc2=s=%s:r=%d:d=%d" % (size, fps, seconds), "-f", "lavfi", "-i", "sine=1000:r=48000:d=%d" % seconds,
                         "-c:v", codec, "-preset", "ultrafast", "-g", str(fps), "-pix_fmt", "yuv420p", *more, "-c:a", "aac", "-f", "mpegts", path], check=True)
    return path


class Again:
    """An encoder in the field: it calls again until it is let in. SRT notices a killed peer after five seconds."""

    def __init__(self, args):
        self.args, self.on, self.p = args, True, None
        self.thread = threading.Thread(target=self.work, daemon=True)
        self.thread.start()

    def work(self):
        while self.on:
            self.p = run(self.args)
            self.p.wait()
            time.sleep(0.3)

    def poll(self):
        return None

    def kill(self):
        self.on = False
        if self.p:
            self.p.kill()

    def wait(self):
        self.thread.join()


def send(path, to):
    return Again(FF + ["-re", "-stream_loop", "-1", "-i", path, "-c", "copy", "-f", "mpegts", to])


def frames(path):
    q = subprocess.run(["ffprobe", "-v", "error", "-count_frames", "-select_streams", "v:0", "-show_entries", "stream=codec_name,nb_read_frames",
                        "-of", "csv=p=0", path], capture_output=True, text=True, timeout=60).stdout.split("\n")[0].strip(",").split(",")
    return (q[0], int(q[1])) if len(q) > 1 and q[1].isdigit() else ("nothing", 0)


def everything():
    avc = movie("avc", "libx264", "640x360", 30, 10)
    hevc = movie("hevc", "libx265", "640x360", 30, 10, "-x265-params", "log-level=error")
    listen, call, refuse, feed, feed2, mtx, out_mtx, out_listen, out_call = ports(9)
    with open(WORK + "/mtx.yml", "w") as f:
        f.write("logLevel: info\nrtsp: no\nrtmp: no\nhls: no\nwebrtc: no\nmoq: no\nsrt: yes\nsrtAddress: 127.0.0.1:%d\npaths:\n  cam1:\n"
                "    srtPublishPassphrase: %s\n    srtReadPassphrase: %s\n" % (mtx, GOOD, GOOD))
    server = subprocess.Popen([MEDIAMTX, WORK + "/mtx.yml"], stdout=open(WORK + "/mtx.log", "w"), stderr=subprocess.STDOUT)
    peers.append(server)
    # The daemon calls the taps, which call the peers.
    tap_mtx, out_mtx = tap(mtx)
    tap_call, near_call = tap(out_call)

    def change(p):
        canvas(p, 640, 360, 30)
        rows = p["inputs"][:4]
        for row, kind in zip(rows, [network("srt://127.0.0.1:%d" % listen, "Listener"), network("srt://127.0.0.1:%d" % call, "Caller"),
                                    network("srt://127.0.0.1:%d" % mtx, "Caller", stream=REQUEST), network("srt://127.0.0.1:%d" % refuse, "Caller", WRONG)]):
            row["kind"] = kind
        o = p["outputs"][0]["id"]
        p["stream_targets"] = [target(5, out_mtx, PUBLISH, o), target(6, out_listen, "unused", o), target(7, near_call, "plain", o)]
        return [number(r["id"]) for r in rows]

    def options(ids):
        a = []
        for i, mode, port in ((0, "listener", listen), (1, "caller", call), (2, "caller", mtx), (3, "caller", refuse)):
            a += ["--srt-input", "%d=%s:127.0.0.1:%d" % (ids[i], mode, port)]
        for t, mode, port, bits in ((5, "caller", out_mtx, 256), (6, "listener", out_listen, 192), (7, "caller", near_call, 128)):
            a += ["--allow-stream", str(t), "--srt-output", "%d=%s:127.0.0.1:%d" % (t, mode, port), "--srt-output-key", "%d=%d" % (t, bits)]
        return a

    # A peer that wants another passphrase than input 4 has.
    guard = transmit("udp://127.0.0.1:%d" % feed2, srt(refuse, "listener", key=16))
    noise = run(FF + ["-re", "-stream_loop", "-1", "-i", avc, "-c", "copy", "-f", "mpegts", "udp://127.0.0.1:%d?pkt_size=1316" % feed2])
    show = Show("srt", change, options)
    watch = Watch(show.p.pid)
    watch.start()

    # Listener input: a wrong passphrase first, then three peers with three key lengths, one of them HEVC.
    show.wait("the listener input listens", 10, lambda: show.input(0)["state"] == "listening")
    p = send(avc, srt(listen, "caller", WRONG, 16))
    time.sleep(4)
    i = show.input(0)
    check("listener input: a caller with the wrong passphrase gets nothing in", i["pictures"] == 0 and i["generation"] == 0, "state %s" % i["state"])
    end(p)
    last = i
    for n, (path, name, key) in enumerate([(avc, "H.264", 16), (hevc, "HEVC", 24), (avc, "H.264", 32)], 1):
        p = send(path, srt(listen, "caller", key=key))
        if show.wait("listener input: %s with AES %d connects" % (name, key * 8), 20, lambda: show.input(0)["generation"] == n and show.input(0)["state"] == "connected"):
            show.wait("listener input: connection %d plays" % n, 15, lambda: show.input(0)["pictures"] > last["pictures"] + 60)
        now = show.input(0)
        check("listener input: connection %d, %s, AES %d; totals go on" % (n, name, key * 8),
              now["pictures"] > last["pictures"] + 60 and now["media_bytes"] > last["media_bytes"] and now["samples"] > last["samples"],
              "%d pictures, %d bytes, %d kb/s, %d damaged, %d retries" % (now["pictures"], now["media_bytes"], now["bitrate_kbps"], now["damaged"], now["retries"]))
        end(p)
        last = now

    # Caller input against srt-live-transmit.
    feeder = run(FF + ["-re", "-stream_loop", "-1", "-i", avc, "-c", "copy", "-f", "mpegts", "udp://127.0.0.1:%d?pkt_size=1316" % feed])
    last = show.input(1)
    for n, key in enumerate((16, 24, 32), 1):
        p = transmit("udp://127.0.0.1:%d" % feed, srt(call, "listener", key=key))
        if show.wait("caller input: connection %d" % n, 20, lambda: show.input(1)["generation"] == n and show.input(1)["state"] == "connected"):
            show.wait("caller input: connection %d plays" % n, 15, lambda: show.input(1)["pictures"] > last["pictures"] + 60)
        now = show.input(1)
        check("caller input: srt-live-transmit, connection %d, AES %d; totals go on" % (n, key * 8),
              now["pictures"] > last["pictures"] + 60 and now["media_bytes"] > last["media_bytes"], "%d pictures, %d retries" % (now["pictures"], now["retries"]))
        end(p)
        last = now
    i = show.input(3)
    check("caller input: a wrong passphrase is refused and said so", i["generation"] == 0 and i["pictures"] == 0 and i["fault"] == "rejected" and i["retries"] > 2,
          "%s, %s, %d retries" % (i["state"], i["fault"], i["retries"]))
    end(guard, noise, feeder)

    # Stream IDs of the "#!::" form, judged by MediaMTX, which takes its path and direction from them.
    show.ask("/api/stream/start", {"target": 5})
    show.wait("caller output: MediaMTX accepts it", 20, lambda: show.output(5)["state"] == "live")
    show.wait("caller input: MediaMTX serves it", 20, lambda: show.input(2)["state"] == "connected" and show.input(2)["pictures"] > 30)
    said = open(WORK + "/mtx.log").read()
    check("stream IDs: MediaMTX read path and direction from both", "publishing to path 'cam1'" in said and "reading from path 'cam1'" in said,
          "%d pictures came back" % show.input(2)["pictures"])

    # Caller output: a listener with another passphrase, the right one, and that one again after it died.
    p = transmit(srt(out_call, "listener", WRONG), "file://con", open(WORK + "/refused.ts", "wb"))
    show.ask("/api/stream/start", {"target": 7})
    time.sleep(5)
    d = show.output(7)
    check("caller output: a wrong passphrase carries nothing", os.path.getsize(WORK + "/refused.ts") == 0 and d["state"] != "live", "%s, %s" % (d["state"], d["fault"]))
    end(p)
    for n in (1, 2):
        path = "%s/called%d.ts" % (WORK, n)
        before = show.output(7)
        p = transmit(srt(out_call, "listener"), "file://con", open(path, "wb"))
        show.wait("caller output: connection %d carries media" % n, 25, lambda: os.path.getsize(path) > 80_000)
        time.sleep(3)  # 80,000 bytes are only some 13 pictures at this rate; the judgement wants more than 30.
        d = show.output(7)
        end(p)
        got = frames(path)
        check("caller output: connection %d to srt-live-transmit" % n, got[0] == "h264" and got[1] > 30 and d["muxed_bytes"] >= before["muxed_bytes"],
              "%s, %d frames, %d reconnects, %d bytes" % (got[0], got[1], d["reconnects"], d["muxed_bytes"]))
        check("caller output: default codec matches the decoded video", (d.get("srt") or {}).get("video_codec") == "H264")
    show.wait("caller output: the second loss is counted too", 15, lambda: show.output(7)["reconnects"] > d["reconnects"])

    # Listener output, called by srt-live-transmit with the wrong and then twice with the right passphrase.
    tap_out, near_out = tap(out_listen)
    show.ask("/api/stream/start", {"target": 6})
    time.sleep(2)
    p = transmit(srt(near_out, "caller", WRONG), "file://con", open(WORK + "/refused2.ts", "wb"))
    time.sleep(3)
    check("listener output: a wrong passphrase carries nothing", os.path.getsize(WORK + "/refused2.ts") == 0)
    end(p)
    for n in (1, 2):
        path = "%s/heard%d.ts" % (WORK, n)
        p = transmit(srt(near_out, "caller"), "file://con", open(path, "wb"))
        show.wait("listener output: caller %d gets media" % n, 40, lambda: os.path.getsize(path) > 80_000)
        time.sleep(3)  # 80,000 bytes are only some 13 pictures at this rate; the judgement wants more than 30.
        end(p)
        got = frames(path)
        d = show.output(6)
        check("listener output: caller %d, srt-live-transmit" % n, got[0] == "h264" and got[1] > 30, "%s, %d frames, %d reconnects" % (got[0], got[1], d["reconnects"]))

    check("key lengths on the wire: 256, 128 and 192 bits as chosen", (tap_mtx.keys, tap_call.keys, tap_out.keys) == ({256}, {128}, {192}),
          "%s %s %s" % (tap_mtx.keys, tap_call.keys, tap_out.keys))
    for t in (5, 6, 7):
        show.ask("/api/stream/stop", {"target": t})
    if not show.wait("every output stops", 40, lambda: all(show.output(t)["state"] in ("off", "stopped") for t in (5, 6, 7))):
        for t in (5, 6, 7):
            print("       output %d: %s" % (t, {k: v for k, v in show.output(t).items() if k in ("state", "desired", "fault", "failure", "reconnects", "finalized", "queued", "encoded")}))
    watch.on = False
    watch.join()
    check("no secret in arguments or environment of any child", not watch.leaks and len(watch.seen) >= 12, "%d FFmpegs in %d looks" % (len(watch.seen), watch.looks))
    code = show.stop()
    log = open(show.log.name).read()
    check("the daemon ends", code == 0, "" if code == 0 else "%s: %s" % (code, log[-400:]))
    check("no secret in the daemon's log", GOOD not in log and WRONG not in log and "m=publish" not in log)
    end(server)


def check_hevc(path, name, tracks):
    """Count decoded pictures and sound from the independent receiver, not the sender's counters."""
    probe = subprocess.run(["ffprobe", "-v", "error", "-threads", "1", "-count_frames", "-show_entries",
                            "format=format_name:stream=codec_type,codec_name,width,height,profile,channels,nb_read_frames",
                            "-of", "json", path], capture_output=True, text=True, timeout=20)
    data = json.loads(probe.stdout) if probe.returncode == 0 else {}
    video = [s for s in data.get("streams", []) if s["codec_type"] == "video"]
    audio = [s for s in data.get("streams", []) if s["codec_type"] == "audio"]

    def decoded(s):
        count = s.get("nb_read_frames", "")
        return count.isdigit() and int(count) > 30

    check(name + " carries decodable HEVC in MPEG-TS",
          data.get("format", {}).get("format_name") == "mpegts" and len(video) == 1 and decoded(video[0])
          and (video[0]["codec_name"], video[0]["width"], video[0]["height"]) == ("hevc", 640, 360), video)
    check(name + " carries %d AAC-LC stereo tracks" % tracks, len(audio) == tracks and
          all(decoded(s) and (s["codec_name"], s.get("profile"), s["channels"]) == ("aac", "LC", 2) for s in audio), audio)


def hevc_outputs():
    """A caller reconnects to a fresh receiver. A listener sends all eight channels as stereo pairs."""
    call, listen = ports(2)

    def change(p):
        canvas(p, 640, 360, 30)
        o = p["outputs"][0]["id"]
        p["stream_targets"] = [target(5, call, PUBLISH, o), target(6, listen, "unused", o)]

    def options(_):
        return ["--allow-stream", "5", "--srt-output-codec", "5=hevc", "--srt-output-latency", "5=240", "--srt-output", "5=caller:127.0.0.1:%d" % call,
                "--allow-stream", "6", "--srt-output", "6=listener:127.0.0.1:%d" % listen, "--srt-output-codec", "6=hevc",
                "--stream-track", "6:First=aux:A", "--stream-track", "6:Second=aux:B", "--stream-track", "6:Third=aux:C"]

    show = Show("hevc-output", change, options)
    watch = Watch(show.p.pid)
    watch.start()
    for t, port, role, receiver, tracks, latency in ((5, call, "Caller", "listener", 1, 240), (6, listen, "Listener", "caller", 4, 120)):
        if role == "Listener":
            show.ask("/api/stream/start", {"target": t})
        for n in range(2 if role == "Caller" else 1):
            name = "HEVC %s connection %d" % (role, n + 1)
            path = "%s/hevc-%s-%d.ts" % (WORK, role, n)
            with open(path, "wb") as out:
                peer = transmit(srt(port, receiver), "file://con", out)
            if role == "Caller" and n == 0:
                show.ask("/api/stream/start", {"target": t})
            # Over two seconds at the faster mux rate, enough for a closed group even on a late join.
            received = show.wait(name, 30, lambda: os.path.getsize(path) >= 700_000 and show.output(t)["state"] == "live")
            status = show.output(t)
            end(peer)
            link = status.get("srt") or {}
            check(name + " reports its role, codec, encryption and tracks",
                  (link.get("role"), link.get("video_codec"), link.get("encrypted"), link.get("audio_tracks")) == (role, "Hevc", True, tracks))
            check(name + " retains its own latency in milliseconds", link.get("latency_ms") == latency)
            if not received:
                break
            check_hevc(path, name, tracks)
            if n:
                check(name + " counted the loss of the first receiver", status["reconnects"] > first)
            first = status["reconnects"]
        show.ask("/api/stream/stop", {"target": t})
        show.wait("HEVC " + role + " stops", 20, lambda: show.output(t)["state"] in ("off", "stopped"))
    watch.on = False
    watch.join()
    check("HEVC secrets stay out of arguments and environment", not watch.leaks and len(watch.seen) >= 3)
    check("the HEVC daemon ends", show.stop() == 0)
    with open(show.log.name) as f:
        log = f.read()
    check("HEVC secrets stay out of the log", GOOD not in log and "m=publish" not in log)


def uhd():
    """What a UHD show receives."""
    for fps, codec in ((15, "libx265"), (15, "libx264"), (30, "libx264")):
        port, = ports(1)
        name = "uhd%d-%s" % (fps, codec[3:])
        path = movie(name, codec, "3840x2160", fps, 4, *(["-x265-params", "log-level=error"] if codec == "libx265" else []))

        def change(p):
            canvas(p, 3840, 2160, fps)
            p["inputs"][0]["kind"] = network("srt://127.0.0.1:%d" % port, "Listener")
            return [number(p["inputs"][0]["id"])]

        show = Show(name, change, lambda ids: ["--srt-input", "%d=listener:127.0.0.1:%d" % (ids[0], port)])
        show.wait("UHD: listening", 10, lambda: show.input(0)["state"] == "listening")
        p = send(path, srt(port, "caller"))
        if show.wait("UHD at %d: pictures" % fps, 30, lambda: show.input(0)["pictures"] > 5):
            time.sleep(1.5)
            a, t = show.input(0), time.time()
            time.sleep(6)
            b, took = show.input(0), time.time() - t
            came, shown = (b["pictures"] - a["pictures"]) / took, (b["pictures"] - a["pictures"] - b["dropped"] + a["dropped"]) / took
            check("UHD %s at %d fps" % ("HEVC" if codec == "libx265" else "H.264", fps), shown > (28 if fps == 30 else 13),
                  "%.1f decoded, %.1f taken by the show each second, %d underruns" % (came, shown, b["underruns"] - a["underruns"]))
        end(p)
        show.stop()


try:
    everything()
    hevc_outputs()
    uhd()
finally:
    end(*peers)
if bad:
    print("FAILED: " + "; ".join(bad)[:1500])
sys.exit(1 if bad else 0)
