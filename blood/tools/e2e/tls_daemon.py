"""One FFmpeg's half of tls_daemon.sh: WORKDIR DIRECTORY-OF-FFMPEG [rtsps, if that one must check RTSPS]. Linux only."""
import glob, json, os, re, secrets, signal, socket, subprocess, sys, time, urllib.request

BIN, WORK, DIR, TOOLS = os.environ["FM_BIN"], os.environ["FM_WORK"], sys.argv[1], sys.argv[2]
MUST_RTSPS = "rtsps" in sys.argv[3:]
OPERATOR, ADMIN, KEY = secrets.token_hex(32), secrets.token_hex(32), "key" + secrets.token_hex(8)
ENV = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=OPERATOR)
if TOOLS:
    ENV["PATH"] = TOOLS + ":" + ENV["PATH"]
FAILED, RUNNING = [], []
os.makedirs(DIR + "/home", mode=0o700)


def check(name, good, detail=""):
    print(("  ok   " if good else "  FAIL ") + name + (" | " + str(detail)[:500] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def ports(n):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(n)]
    out = [s.getsockname()[1] for s in held]
    for s in held:
        s.close()
    return out


def start(args, log, **more):
    p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=open(log, "a"), stderr=subprocess.STDOUT, **more)
    RUNNING.append(p)
    return p


def text(path):
    return open(path, errors="replace").read() if os.path.exists(path) else ""


def wait(what, seconds, ready):
    end = time.time() + seconds
    while time.time() < end:
        try:
            if ready():
                return True
        except (OSError, ValueError, KeyError):
            pass
        time.sleep(0.1)
    print("  no %s in %d s" % (what, seconds))
    return False


class Server:
    """A mediamtx with one certificate and a camera on it, which arrives without TLS."""

    def __init__(self, cert):
        self.log = "%s/%s.server" % (DIR, cert)
        plain, self.rtsps, rtmp, self.rtmps = ports(4)
        with open(self.log + ".yml", "w") as f:
            f.write("logLevel: info\nhls: no\nwebrtc: no\nsrt: no\nmoq: no\nrtspTransports: [tcp]\nrtspEncryption: optional\nrtmpEncryption: optional\n"
                    "rtspAddress: 127.0.0.1:%d\nrtspsAddress: 127.0.0.1:%d\nrtmpAddress: 127.0.0.1:%d\nrtmpsAddress: 127.0.0.1:%d\n" % (plain, self.rtsps, rtmp, self.rtmps) +
                    "".join("%sServer%s: %s/certs/%s.%s\n" % (a, b, WORK, cert, c) for a in ("rtsp", "rtmp") for b, c in (("Key", "key"), ("Cert", "pem"))) + "paths: { all_others: {} }\n")
        start([WORK + "/mediamtx/mediamtx", self.log + ".yml"], self.log)
        wait("server", 20, lambda: socket.create_connection(("127.0.0.1", rtmp), 1).close() is None)
        start(["ffmpeg", "-nostdin", "-v", "error", "-re", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=25", "-f", "lavfi", "-i", "sine=440:r=48000", "-c:v", "libx264", "-preset", "ultrafast",
               "-g", "12", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2", "-f", "flv", "rtmp://127.0.0.1:%d/cam" % rtmp], self.log + ".cam")
        if not wait("camera on the %s server" % cert, 20, lambda: "is publishing to path 'cam'" in text(self.log)):
            raise SystemExit("FAILED: " + text(self.log)[-600:])


def show(where, server, host="localhost"):
    os.makedirs(where)
    subprocess.run([BIN + "/freemix-cli", "new", where + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(where + "/s.freemix/project.json"))
    p = whole["project"]
    p["settings"]["frame_rate"] = {"num": 25, "den": 1}
    p["settings"]["video"].update(dims={"width": 320, "height": 180}, rate={"num": 25, "den": 1})
    row0 = p["inputs"][0]
    strip0 = next(s for s in p["input_audio_strips"] if s["input"] == row0["id"])
    for cam, url, transport in ((101, "rtsps://%s:%d/cam" % (host, server.rtsps), "RtspTcp"), (102, "rtmps://%s:%d/cam" % (host, server.rtmps), "Auto")):
        row, strip = json.loads(json.dumps(row0)), json.loads(json.dumps(strip0))
        row.update(id={"value": cam}, name="Cam %d" % cam, kind={"NetworkStream": {"config": {"url": url, "transport": transport, "reconnect_attempts": 100}}})
        strip["input"] = {"value": cam}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    p["stream_targets"] = [{"id": 5, "name": "out", "protocol": "Rtmps", "endpoint": "rtmps://%s:%d/live" % (host, server.rtmps), "backup_endpoint": None, "key": KEY,
                            "output": p["outputs"][0]["id"], "startup": "ReconcileDesiredState", "running": True, "video_bitrate_kbps": 4500,
                            "reconnect_delay_ms": 200, "reconnect_attempts": 3, "srt_latency_ms": None, "srt_passphrase": None}]
    json.dump(whole, open(where + "/s.freemix/project.json", "w"))


def launch(where, rtsps, authority=True, rtmps=True, stream=True):
    http, control = ports(2)
    args = [BIN + "/freemixd", "serve", where + "/s.freemix", "--native-media", "--port", str(http), "--control-listen", "127.0.0.1:%d" % control, "--allow-network-input", "101",
            "--allow-network-input", "102", ] + (["--allow-stream", "5"] if stream else [])
    if rtmps:
        args += ["--record-direct", "102=%s/rtmps.mp4" % where]
    if authority:
        args += ["--tls-ca-file", WORK + "/certs/ca.pem"]
    if rtsps:
        args += ["--record-direct", "101=%s/rtsps.mp4" % where]
    return http, start(args, where + "/log", env=ENV)


def status(http):
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % http, headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(q, timeout=5) as r:
        return json.load(r)


def pictures(path):
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-count_packets", "-show_entries", "stream=nb_read_packets", "-of", "csv=p=0", path], capture_output=True, text=True)
    return int(r.stdout.strip() or 0) if r.returncode == 0 else 0


def one(cert, server, rtsps, authority=True):
    name = cert if authority else cert + ", its authority not named"
    where = "%s/show-%s-%s" % (DIR, cert, authority)
    show(where, server)
    before = len(text(server.log))
    http, daemon = launch(where, rtsps, authority)
    good = cert == "good" and authority
    s = {}
    up = wait("status", 40, lambda: daemon.poll() is not None or status(http)["destinations"]) and daemon.poll() is None
    if not up:
        check(name + ": the show runs", False, text(where + "/log")[-400:])
        return
    if good:
        wait("RTMPS stream at its server", 30, lambda: KEY in text(server.log)[before:])
    # Long enough for several tries of everything that tries again.
    time.sleep(5)
    s = status(http)
    daemon.send_signal(signal.SIGTERM)
    try:
        code = daemon.wait(60)
    except subprocess.TimeoutExpired:
        daemon.kill()
        code = "hangs"
    # A show whose stream has failed says so with its exit code.
    check(name + ": the show ends by itself", code == (0 if good else 1), code)
    said = text(server.log)[before:]
    target = next(d for d in s["destinations"] if d["kind"] == "stream")
    check(name + ": the server %s the stream" % ("gets" if good else "does not hear of"), ("is publishing to path 'live/%s'" % KEY in said) == good and (KEY in said) == good and (target["state"] == "live") == good,
          "%s %s" % (target["state"], target["fault"]))
    for way in ("rtsps", "rtmps") if rtsps else ("rtmps",):
        n = sum(pictures(f) for f in glob.glob(where + "/" + way + "*.mp4*"))
        check("%s: the %s camera is %s" % (name, way, "copied" if good else "not copied"), n > 50 if good else n == 0, "%d pictures" % n)
    print("  its inputs and copies in the status: " + json.dumps(s.get("direct"))[:500])


try:
    version = subprocess.run(["ffmpeg", "-version"], env=ENV, capture_output=True, text=True).stdout
    print("FFmpeg: " + version.splitlines()[0] + (", OpenSSL" if "--enable-openssl" in version else ", GnuTLS" if "--enable-gnutls" in version else ""))
    servers = {c: Server(c) for c in ("good", "wrong", "self", "old")}
    # Whether this FFmpeg can check RTSPS is asked of the show, and must agree with what this run expects.
    # Whether it takes a server given by IP address for what it says: with OpenSSL only from 9.1 on, which is libavformat 63.16.
    number = [int(n) for n in re.search(r"^libavformat\s+(\d+)\.\s*(\d+)", version, re.M).groups()]
    blind = "--enable-openssl" in version and number < [63, 16]
    where = DIR + "/ask"
    show(where, servers["good"])
    http, daemon = launch(where, True)
    wait("answer to an RTSPS copy", 40, lambda: daemon.poll() is not None or status(http)["destinations"])
    can = daemon.poll() is None
    if can:
        daemon.send_signal(signal.SIGTERM)
        daemon.wait(60)
    check("the show %s an RTSPS copy with this FFmpeg" % ("accepts" if can else "refuses"), can or (daemon.returncode != 0 and "direct recording needs" in text(where + "/log")), text(where + "/log")[-300:] if not can else "")
    if MUST_RTSPS:
        check("this FFmpeg checks RTSPS", can)
    if os.path.exists(where + "/rtsps.mp4") and not can:
        check("a refused launch makes no file", False)
    one("good", servers["good"], can)
    one("good", servers["good"], can, False)
    # The same by IP address, where an OpenSSL one checks no name, not even in 8.1; 9.1 does.
    # Either the launch is refused with the reason, or the server's certificate is, and either way it learns nothing.
    for way in ("copy", "stream"):
        where = "%s/address-%s" % (DIR, way)
        show(where, servers["wrong"], "127.0.0.1")
        http, daemon = launch(where, False, rtmps=way == "copy", stream=way == "stream")
        wait("answer to an address", 40, lambda: daemon.poll() is not None or bool(status(http)))
        if daemon.poll() is None:
            time.sleep(4)
            now = status(http)
            state = [d["state"] for d in now["destinations"] if d["kind"] == "stream"] or [d["state"] for d in now["direct"]]
            daemon.send_signal(signal.SIGTERM)
            daemon.wait(60)
            check("by address, a %s with an impostor does not come about" % way, not blind and state[0] in ("failed", "waiting"), state)
        else:
            check("by address, a %s is refused, as this FFmpeg would not look whose certificate it gets" % way, blind and "given by IP address" in text(where + "/log"), text(where + "/log")[-250:])
    check("by address, the impostor was not told the key", KEY not in text(servers["wrong"].log))
    for c in ("wrong", "self", "old"):
        one(c, servers[c], can)
finally:
    for p in RUNNING:
        if p.poll() is None:
            p.kill()
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:1500])
sys.exit(1 if FAILED else 0)
