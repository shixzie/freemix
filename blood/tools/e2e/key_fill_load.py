"""See key_fill_load.sh. Usage: key_fill_load.py DAEMON WORK. Linux only."""
import json, os, signal, socket, subprocess, sys, time, urllib.request

DAEMON, WORK = sys.argv[1], sys.argv[2]
TOKEN, W, H, FPS, SECONDS, BITS = "operator-" * 5, 640, 360, 30, 90, 12


def free_port():
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0))
        return s.getsockname()[1]


def clip(out):
    """Upper half: the picture's number as twelve black or white blocks. Lower half: noise, so that encoding is work."""
    blocks = "geq=lum='if(lt(Y,%d),if(mod(floor(N/pow(2,floor(X*%d/%d))),2),235,16),128)':cb=128:cr=128" % (H // 2, BITS, W)
    noise = "split[a][b];[b]crop=%d:%d:0:%d,noise=alls=60:allf=t[c];[a][c]overlay=0:%d" % (W, H // 2, H // 2, H // 2)
    subprocess.run(["ffmpeg", "-v", "error", "-y", "-f", "lavfi", "-i", "nullsrc=s=%dx%d:r=%d,format=yuv420p,%s,%s,format=yuv420p" % (W, H, FPS, blocks, noise),
                    "-f", "lavfi", "-i", "sine=sample_rate=48000", "-t", str(SECONDS), "-c:a", "mp2", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "20", "-g", str(FPS), "-f", "mpegts", out], check=True)


def numbers(path):
    """The number that each picture of a file carries, or None where a block is neither black nor white."""
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", path, "-map", "0:v:0", "-fps_mode", "passthrough", "-vf", "crop=%d:%d:0:0,scale=%d:1:flags=area,format=gray" % (W, H // 2, BITS * 8),
                          "-f", "rawvideo", "-"], capture_output=True, check=True).stdout
    out, row = [], BITS * 8
    for i in range(0, len(raw) - row + 1, row):
        mid = [raw[i + b * 8 + 4] for b in range(BITS)]
        out.append(None if any(70 < v < 185 for v in mid) else sum((v >= 185) << b for b, v in enumerate(mid)))
    return out


def status(port):
    q = urllib.request.Request("http://127.0.0.1:%d/api/media/status" % port, headers={"Authorization": "Bearer " + TOKEN})
    with urllib.request.urlopen(q, timeout=20) as r:
        return json.load(r)


def report(port):
    return status(port).get("key_fill") or {}


def encoder(daemon, name):
    """The child of the daemon that writes this file."""
    for p in os.listdir("/proc"):
        try:
            if p.isdigit() and name.encode() in open("/proc/%s/cmdline" % p, "rb").read() and int(open("/proc/%s/stat" % p).read().rsplit(")", 1)[1].split()[1]) == daemon:
                return int(p)
        except (OSError, ValueError, IndexError):
            pass
    raise RuntimeError("no encoder writes " + name)


def main():
    clip(WORK + "/graphic.ts")
    env = dict(os.environ, HOME=WORK, FREEMIX_OPERATOR_TOKEN=TOKEN)
    show = WORK + "/s.freemix"
    subprocess.run([DAEMON, "serve", show, "--port", str(free_port()), "--once"], env=env, check=True, stdout=subprocess.DEVNULL, timeout=60)
    with open(show + "/project.json") as f:
        doc = json.load(f)
    p, srt, port = doc["project"], free_port(), free_port()
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    one = p["inputs"][0]["id"]["value"]
    p["main_mix"] = {"desired_program": {"value": one}, "desired_preview": {"value": p["inputs"][1]["id"]["value"]}}
    p["inputs"][0]["kind"] = {"NetworkStream": {"config": {"url": "srt://127.0.0.1:%d" % srt, "mode": "Caller", "reconnect_attempts": 200, "reconnect_delay_ms": 200}}}
    with open(show + "/project.json", "w") as f:
        json.dump(doc, f)
    log = open(WORK + "/log", "w")
    # The stream breaks when the machine is crowded enough. Then it starts again, with number 0.
    sender = subprocess.Popen(["sh", "-c", 'while :; do "$@"; echo again >&2; sleep 0.2; done', "sender", "ffmpeg", "-nostdin", "-v", "quiet", "-re", "-i", WORK + "/graphic.ts", "-c", "copy", "-f", "mpegts", "srt://127.0.0.1:%d?mode=listener&transtype=live" % srt],
                              stderr=open(WORK + "/sender", "w"), start_new_session=True)
    time.sleep(0.7)
    daemon = subprocess.Popen([DAEMON, "serve", show, "--port", str(port), "--native-media", "--allow-network-input", str(one), "--key-fill-input", str(one),
                               "--key-fill-fill", WORK + "/fill.mp4", "--key-fill-key", WORK + "/key.mp4", "--key-fill-matte", "luma", "--key-fill-color", "premultiplied",
                               "--key-fill-bitrate-kbps", "8000"], stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    burners, seen = [], []

    def note(name):
        r = report(port)
        seen.append((name, r.get("pairs", 0), r.get("repeated", 0), r.get("dropped", 0)))
        print("  after %-22s %s" % (name, json.dumps(r)), flush=True)

    try:
        until = time.time() + 40
        while True:
            try:
                r = report(port)
                if r.get("pairs", 0) > 5 * FPS and not r.get("source_fault"):
                    break
            except OSError:
                pass
            if daemon.poll() is not None or time.time() > until:
                print(open(WORK + "/log").read()[-2500:], json.dumps(status(port))[:4000] if daemon.poll() is None else "ended")
                raise RuntimeError("the graphic does not reach the pair")
            time.sleep(0.5)
        note("a quiet start")
        burners = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(2 * os.cpu_count())]
        time.sleep(12)
        note("a crowded machine")
        for b in burners:
            b.kill()
            b.wait()
        for name, pause in (("key.mp4", 4), ("fill.mp4", 4), ("key.mp4", 1), ("fill.mp4", 1)):
            pid = encoder(daemon.pid, name)
            os.kill(pid, signal.SIGSTOP)
            time.sleep(pause)
            os.kill(pid, signal.SIGCONT)
            time.sleep(4)
            note("%d s without %s" % (pause, name))
    finally:
        for b in burners:
            b.kill()
        if daemon.poll() is None:
            daemon.send_signal(signal.SIGTERM)
        try:
            code = daemon.wait(60)
        except subprocess.TimeoutExpired:
            daemon.kill()
            code = "hung"
        os.killpg(sender.pid, signal.SIGKILL)
        sender.wait()
        restarts = open(WORK + "/sender").read().count("again")
    fill, key = numbers(WORK + "/fill.mp4"), numbers(WORK + "/key.mp4")
    pairs = list(zip(fill, key))
    wrong = [i for i, (a, b) in enumerate(pairs) if a != b]
    # What one picture of difference between the files would look like here.
    shifted = sum(1 for a, b in zip(fill, key[1:]) if a != b)
    # Before the graphic arrives both are empty, which reads as number 0.
    moving, unread = len({a for a in fill if a}), sum(a is None or b is None for a, b in pairs)
    back = sum(1 for a, b in zip(fill, fill[1:]) if a and b and b < a)
    still = sum(1 for a, b in zip(fill, fill[1:]) if a and a == b)
    print("  exit %s; fill %d pictures, key %d; %d different numbers, %d pictures shown again, %d steps back in %d starts of the stream, %d unreadable, %d pairs that differ %s"
          % (code, len(fill), len(key), moving, still, back, restarts + 1, unread, len(wrong), [(i, pairs[i]) for i in wrong[:8]]), flush=True)
    print("  a key one picture late would differ in %d places" % shifted)
    faults = [text for bad, text in (
        (code != 0, "the daemon did not end well"), (len(fill) != len(key), "the files have different lengths"), (wrong, "a key belongs to another fill"),
        (unread > len(pairs) // 100, "too many pictures cannot be read"), (back > restarts, "the graphic ran backwards"), (moving < 12 * FPS, "the graphic hardly moved"),
        (shifted < moving // 2, "a late key would not be noticed"),
        (not seen or seen[-1][2] + seen[-1][3] <= seen[0][2] + seen[0][3], "no encoder fell behind, so this proved nothing")) if bad]
    for text in faults:
        print("  WRONG: " + text)
    if faults:
        print(open(WORK + "/log").read()[-2500:])
    return not faults


sys.exit(0 if main() else 1)
