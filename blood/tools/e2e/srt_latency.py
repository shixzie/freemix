"""See srt_latency.sh: WORKDIR MOST_MS_BEYOND."""
import json, os, secrets, signal, socket, subprocess, sys, threading, time, urllib.request

import clock_camera

DIR, MOST, BIN = sys.argv[1], int(sys.argv[2]), os.environ["FM_BIN"]
W, H, FPS = clock_camera.W, clock_camera.H, clock_camera.FPS
OPERATOR, ADMIN = secrets.token_hex(32), secrets.token_hex(32)
ENV = dict(os.environ, HOME=DIR + "/home", FREEMIX_ADMIN_TOKEN=ADMIN, FREEMIX_OPERATOR_TOKEN=OPERATOR)
os.makedirs(DIR + "/home", mode=0o700, exist_ok=True)
now = clock_camera.now
BAD, RUN = [], []


def port(kind):
    s = socket.socket(socket.AF_INET, kind)
    s.bind(("127.0.0.1", 0))
    p = s.getsockname()[1]
    s.close()
    return p


def camera(url):
    p = clock_camera.sender(url, DIR + "/sender.log")
    RUN.append(p)
    return p


def middle(x):
    return sorted(x)[len(x) // 2] if x else None


def child_alone(latency):
    p = port(socket.SOCK_DGRAM)
    # As `stream_picture` of pkgs/live_source writes it.
    keeps = "eq(sar,1)*eq(min(%d/w,%d/h),1)*(eq(w,%d)+eq(mod(w,2),0))" % (W, H, W)
    fit = ("setsar='if(%s,1,sar*1000)':max=1000000,scale=w='if(eq(sar,1),iw,min(%d,2*round(%d*dar/2000)))':h='if(eq(sar,1),ih,min(%d,round(%d*1000/dar)))'"
           ":in_h_chr_pos=0:out_h_chr_pos=128,") % (keeps, W, H, H, W)
    moved = "gt(hsub,1)*eq(sar,1)"
    k = "if(%s,2*floor(iw/2)-2,2)" % moved
    seat = ("split=3[ca][cb][cc];[ca]crop='{k}':ih:0:0:exact=1[cd];[cb]crop='{k}':ih:'2*{m}':0:exact=1[ce];[cc]crop='iw-{k}':ih:'{k}':0:exact=1[cf];"
            "[cd][ce]blend=c1_opacity=0.75:c2_opacity=0.75[cg];[cg][cf]hstack,setsar=1,scale=in_h_chr_pos=128,").format(k=k, m=moved)
    vf = "fps=30/1:start_time=0," + fit + seat + "format=rgba,pad=%d:%d:(ow-iw)/2:(oh-ih)/2:color=black@0" % (W, H)
    r = subprocess.Popen(["ffmpeg", "-nostdin", "-hide_banner", "-nostats", "-v", "error", "-filter_threads", "2", "-threads", "2", "-protocol_whitelist", "pipe,srt", "-format_whitelist", "concat,mpegts", "-safe", "0",
                          "-f", "concat", "-i", "pipe:0", "-map", "0:V:0", "-vf", vf, "-fps_mode", "passthrough", "-c:v", "rawvideo", "-f", "rawvideo", "pipe:1",
                          "-map", "0:a:0", "-af", "aresample=48000:async=1:first_pts=0", "-ar", "48000", "-ac", "2", "-c:a", "pcm_f32le", "-f", "f32le", "-y", "/dev/null"],
                         stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
    RUN.append(r)
    r.stdin.write(("ffconcat version 1.0\nfile 'srt://127.0.0.1:%d?mode=listener&latency=%d'\n" % (p, latency * 1000)).encode())
    r.stdin.close()
    time.sleep(0.5)
    s = camera("srt://127.0.0.1:%d?mode=caller&latency=%d" % (p, latency * 1000))
    threading.Timer(12, r.kill).start()
    got = []
    while True:
        b = r.stdout.read(W * H * 4)
        if len(b) < W * H * 4:
            break
        got.append((now(), clock_camera.read(b[W * 4 * (H // 2):], 4)))
    s.kill()
    return middle([a - b for a, b in got if a > got[-1][0] - 4000]) if got else None


def get(path):
    q = urllib.request.Request("http://127.0.0.1:%d%s" % (HTTP, path), headers={"Authorization": "Bearer " + OPERATOR})
    with urllib.request.urlopen(q, timeout=5) as r:
        return r.read()


def through_show(latency):
    global HTTP
    where = "%s/%d" % (DIR, latency)
    os.makedirs(where)
    subprocess.run([BIN + "/freemix-cli", "new", where + "/s.freemix"], check=True, stdout=subprocess.DEVNULL)
    whole = json.load(open(where + "/s.freemix/project.json"))
    p, srt = whole["project"], port(socket.SOCK_DGRAM)
    p["settings"]["frame_rate"] = {"num": FPS, "den": 1}
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate={"num": FPS, "den": 1})
    p["inputs"][0]["kind"] = {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % srt, "mode": "Listener", "reconnect_attempts": 200, "reconnect_delay_ms": 200, "jitter_ms": latency}}}
    ident = p["inputs"][0]["id"]["value"]
    json.dump(whole, open(where + "/s.freemix/project.json", "w"))
    HTTP, control = port(socket.SOCK_STREAM), port(socket.SOCK_STREAM)
    d = subprocess.Popen([BIN + "/freemixd", "serve", where + "/s.freemix", "--native-media", "--port", str(HTTP), "--control-listen", "127.0.0.1:%d" % control,
                          "--srt-input", "%d=listener:127.0.0.1:%d" % (ident, srt)], env=ENV, stdin=subprocess.DEVNULL, stdout=open(where + "/log", "w"), stderr=subprocess.STDOUT)
    RUN.append(d)
    state = lambda: json.loads(get("/api/media/status"))["srt"]["inputs"][0]
    end = time.time() + 40
    while time.time() < end:
        try:
            if state()["state"] == "listening":
                break
        except (OSError, KeyError, IndexError):
            pass
        time.sleep(0.2)
    else:
        raise SystemExit("FAILED: not listening: " + open(where + "/log").read()[-1500:])
    s = camera("srt://127.0.0.1:%d?mode=caller&latency=%d" % (srt, latency * 1000))
    late, queue = [], []
    end = time.time() + latency / 1000 + 14
    while time.time() < end:
        at = now()
        png = get("/api/monitor/program")
        raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "pipe:0", "-vf", "scale=%d:%d:flags=neighbor" % (W, H), "-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"], input=png, capture_output=True).stdout
        if len(raw) == W * H and time.time() > end - 6:
            late.append(at - clock_camera.read(raw[W * (H // 2):], 1))
            queue.append(state()["buffered"])
        time.sleep(0.1)
    last = state()
    s.kill()
    d.send_signal(signal.SIGTERM)
    d.wait(60)
    return middle(late), middle(queue), last


try:
    print("  %d processors" % os.cpu_count())
    for latency in (120, 2000):
        alone = child_alone(latency)
        program, queue, last = through_show(latency)
        ok = program is not None and latency <= program <= latency + MOST
        print("  %s   latency %d ms: %s ms after FFmpeg, %s pictures (%d ms) in the show's queue, %s ms on Program: %s beyond what was asked for (at most %d); %d dropped, %d underruns" % (
            "ok" if ok else "FAIL", latency, alone, queue, (queue or 0) * 1000 // FPS, program, program and program - latency, MOST, last["dropped"], last["underruns"]))
        if not ok:
            BAD.append(latency)
finally:
    for r in RUN:
        if r.poll() is None:
            r.kill()
sys.exit(1 if BAD else 0)
