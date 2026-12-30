"""The cases of replay_direct.sh. What the daemon measured is only read from its files, never used as the truth."""
import bisect, collections, hashlib, json, os, subprocess, sys, threading, time, urllib.request

sys.path.insert(0, "tools/e2e")
import replay_export as rx
from url_lib import server

KEY = "k" * 40
RTSP, RTMP, STILL, PUSH = 101, 102, 103, 104
check = rx.check


class Still(rx.Camera):
    """The same picture for ever."""

    def run(self):
        frame, n = rx.picture(self.cam, 4711), 0
        try:
            while not self.off:
                time.sleep(max(0, rx.START + n / rx.FPS - time.time()))
                self.p.stdin.write(frame)
                n = max(n + 1, int((time.time() - rx.START) * rx.FPS) - 5)
        except (BrokenPipeError, ValueError):
            pass


class Push(rx.Camera):
    """Publishes to the daemon itself."""

    def __init__(self, cam, port):
        threading.Thread.__init__(self, daemon=True)
        self.cam, self.off = cam, False
        self.p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{rx.W}x{rx.H}", "-r", str(rx.FPS), "-i", "pipe:0",
                                   "-re", "-f", "lavfi", "-i", f"aevalsrc={rx.TONE_PEAK}*sin(2*PI*{rx.CAMS[cam]}*t)|{rx.TONE_PEAK}*sin(2*PI*{rx.CAMS[cam]}*t):s=48000",
                                   "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-crf", "16", "-g", "15", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k",
                                   "-f", "flv", f"rtmp://127.0.0.1:{port}/live/{KEY}"], stdin=subprocess.PIPE, stderr=open(f"{rx.WORK}/cam{cam}.log", "w"))
        self.start()


class Daemon(rx.Daemon):
    def launch(self):
        if "--record-program" not in self.args:
            a, d = self.args, self.dir
            self.push, = rx.ports(1)
            whole = json.load(open(self.bundle + "/project.json"))
            for row in whole["project"]["inputs"]:
                net = row["kind"].get("NetworkStream", {}).get("config") if isinstance(row["kind"], dict) else None
                if row["id"]["value"] == RTMP:
                    net.update(url=f"rtmp://127.0.0.1:{rx.RTMP_PORT}/cam{RTMP}", transport="Auto")
                if row["id"]["value"] == PUSH:
                    net.update(url=f"rtmp://127.0.0.1:{self.push}/live", transport="Auto", mode="Listener", reconnect_attempts=1000)
            json.dump(whole, open(self.bundle + "/project.json", "w"))
            os.makedirs(f"{rx.WORK}/grants", exist_ok=True)
            with open(os.open(f"{rx.WORK}/grants/rtmp.json", os.O_CREAT | os.O_WRONLY, 0o600), "w") as f:
                json.dump({"version": 1, "port": self.push, "publishers": [{"input": PUSH, "app": "live", "key_sha256": hashlib.sha256(KEY.encode()).hexdigest(), "channels": 2}]}, f)
            i = a.index(str(PUSH))
            del a[i - 1:i + 1]
            for flag in ("--record-direct", "--record-iso", "--record-iso"):
                i = a.index(flag)
                del a[i:i + 2]
            for cam in (RTSP, RTMP):
                a += ["--record-iso", f"{cam}={d}/rec/cam{cam}.mp4"]
            for cam in (RTSP, RTMP, STILL):
                a += ["--record-direct", f"{cam}={d}/rec/direct{cam}.mp4"]
            a += ["--rtmp-publishers", f"{rx.WORK}/grants/rtmp.json", "--rtmp-record", f"{PUSH}={d}/rec/direct{PUSH}.mp4", "--record-program", f"{d}/rec/program.mp4", "--record-on-start"]
        super().launch()


def sheet(d, cam):
    try:
        return json.load(open(f"{d.dir}/rec/direct{cam}.mp4.sync.json"))
    except OSError:
        return None


def times_of(path):
    r = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v:0", "-show_entries", "packet=pts_time", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.split()
    t = sorted(float(x.strip(",")) for x in r if x.strip(",") != "N/A")
    return [x - t[0] for x in t]


def steady(shown):
    """Without the first seconds, where the show holds an input's first picture and then catches up."""
    return {k: v for k, v in shown.items() if k > min(shown) + 4 * rx.FPS} if shown else {}


def apart(d, cam, truth):
    """Frames by which the direct file's pictures are newer than what the show had at the same moment, by the measured place alone."""
    s, path = sheet(d, cam), f"{d.dir}/rec/direct{cam}.mp4"
    times, nums = times_of(path), rx.file_numbers(path)
    out = []
    for at, n in truth.items():
        i = bisect.bisect_right(times, at / rx.FPS - s["measured"]["start_us"] / 1e6 + 0.002) - 1
        if 0 <= i < len(nums) and i + 1 < len(times) and nums[i]:
            out.append((nums[i][1] - n, at))
    return out


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    rx.CAMS[PUSH] = 1100
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(RTSP), rx.Camera(RTMP), Still(STILL)]
    d = None
    try:
        time.sleep(3)
        d = Daemon("direct")
        cams.append(Push(PUSH, d.push))
        m = d.session()
        zero = rx.number(m["start_timecode"])
        for what, body in (("preview", {"input": PUSH}), ("cut", {})):
            ask = urllib.request.Request(f"http://127.0.0.1:{d.http}/api/switch/{what}", json.dumps(dict(body, idempotency_key="direct-" + what)).encode(),
                                         {"Authorization": f"Bearer {rx.OPERATOR}", "Content-Type": "application/json"})
            urllib.request.urlopen(ask, timeout=10).read()
        end, since = time.time() + 60, time.time()
        while time.time() < end and not all((sheet(d, c) or {}).get("measured") for c in (RTSP, RTMP, PUSH)):
            time.sleep(0.2)
        got = {c: (sheet(d, c) or {}).get("measured") for c in (RTSP, RTMP, PUSH, STILL)}
        if not check("every moving source is measured without anybody's help", all(got[c] for c in (RTSP, RTMP, PUSH)), f"after {time.time() - since:.1f} s {got}; {d.direct()[0]}"):
            print(open(d.log).read()[-1500:], open(f"{rx.WORK}/cam{PUSH}.log").read()[-500:])
            return
        time.sleep(8)
        # The end of what the session has, less what direct recordings are late.
        at = round((time.time() - since) * rx.FPS) - 150
        r = d.do("replay", "capture-recorded", m["session"], rx.label(zero + at), rx.label(zero + at + 60), "--inputs", f"{RTSP},{PUSH}", "--name", "push")
        check("a publisher's own recording is replayed without a stated delay", r.returncode == 0, r.stderr[-200:])
        r = d.cli("replay", "capture-recorded", m["session"], rx.label(zero + at), rx.label(zero + at + 60), "--inputs", STILL)
        check("a source that stands still stays refused, with a reason", r.returncode != 0 and "--direct-delay" in r.stderr and "compared" in r.stderr and not got[STILL], r.stderr.strip()[-260:])
        r = d.cli("replay", "capture-recorded", m["session"], rx.label(zero + at), rx.label(zero + at + 60), "--inputs", STILL, "--direct-delay", f"{STILL}=0")
        check("an operator's own number still works for it", r.returncode == 0, r.stderr[-200:])
        row = next((e for e in d.status()["events"] if e["name"] == "push"), None)
        if row:
            d.do("reel", "create", "push", f"{row['id']}:{PUSH}")
            r = d.do("reel", "export", d.status("reel")["reels"][-1]["reel"], "/exports/push.mp4", "--wait", "--seconds", "120")
            check("its reel is exported", r.returncode == 0)
        time.sleep(3)
        check("the daemon ends in order", d.stop() == 0)
        m = d.session()
        show = {}
        for f in m["files"]:
            role = f["role"]
            cam = PUSH if "Program" in role else role["Iso"]["input"]
            nums = rx.file_numbers(f"{d.dir}/rec/{f['file']}")
            # A recording can go on in another file, whose place in the session the manifest tells as well.
            show.setdefault(cam, {}).update({f["start"] + i: n[1] for i, n in enumerate(nums) if n and n[0] == cam})
        for cam, name in ((RTSP, "RTSP"), (RTMP, "RTMP"), (PUSH, "the RTMP publisher")):
            s, rows = sheet(d, cam), apart(d, cam, steady(show[cam]))
            off = [o for o, _ in rows]
            if len(off) <= 200:
                check(f"{name}: there is enough to compare", False, f"{len(off)} pictures")
                continue
            uneven = collections.Counter(show[cam][at + 1] - show[cam][at] for _, at in rows if at + 1 in show[cam])
            print(f"  {name}: steps between the show's own pictures {dict(uneven)}")
            bound = -(-(s["measured"]["within_us"] + s["drift_us"]) * rx.FPS // 1_000_000) + 1
            mean = sum(off) / max(1, len(off))
            check(f"{name}: its place is right within the stated bound", len(off) > 200 and max(map(abs, off)) <= bound,
                  f"{len(off)} pictures, {min(off)}..{max(off)} frames, mean {mean:+.2f}; stated {bound} ({s['measured']['within_us'] / 1000:.0f} ms by comparison, {s['drift_us'] / 1000:.0f} ms of arrivals); show {(s['measured']['start_us'] - s['arrival_us']) / 1000:.0f} ms later than the packets")
        if row:
            shown = rx.pictures(f"{d.dir}/out/push.mp4")
            diff = [a[1] - show[PUSH][at + i] for i, a in enumerate(shown) if a and at + i in show[PUSH]]
            loose = row["loose"][0]["frames"]
            check("the publisher's replay shows what Program had at that moment", len(diff) >= 55 and max(map(abs, diff)) <= loose, f"{min(diff)}..{max(diff)} frames over {len(diff)}, stated {loose}")
    finally:
        for c in cams:
            c.stop()
        if d and d.p.poll() is None:
            d.p.kill()
        mtx.kill()
    if rx.FAILED:
        print("failed: " + ", ".join(rx.FAILED))
        raise SystemExit(1)


main()
