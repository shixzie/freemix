"""The cases of listener_cadence.sh. The judge knows the number in every published picture and that the tone never stops."""
import hashlib, json, os, subprocess, sys, threading, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx

KEY, WORD = "k" * 40, "correct-horse-battery"
RTMP, SRT = 101, 102
STARTS, SECONDS = int(os.environ.get("LISTENER_STARTS", "3")), 24
SETTLED = 60  # Pictures after the first one that are not judged.
del rx.CAMS[103]


class Neighbours(threading.Thread):
    """Processor time of everything on this machine that is not ours, and what the provider took away."""

    def __init__(self):
        super().__init__(daemon=True)
        self.off, self.seconds, self.worst, self.began, self.steal = False, 0.0, {}, time.time(), self.stolen()
        self.start()

    @staticmethod
    def stolen():
        row = list(map(int, open("/proc/stat").readline().split()[1:9]))
        return row[7], sum(row)

    def look(self):
        rows = {}
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try:
                name, rest = open(f"/proc/{pid}/stat").read().split("(", 1)[1].rsplit(")", 1)
            except (OSError, IndexError):
                continue
            f = rest.split()
            rows[int(pid)] = (int(f[1]), int(f[11]) + int(f[12]), name, int(f[3]))
        return rows

    def run(self):
        tick, before, mine = os.sysconf("SC_CLK_TCK"), self.look(), {os.getpid()}
        session = os.getsid(0)
        while not self.off:
            time.sleep(1)
            now = self.look()
            for pid, (parent, _, _, own) in sorted(now.items()):
                if parent in mine or own == session:
                    mine.add(pid)
            for pid, (_, used, name, _) in now.items():
                spent = (used - before.get(pid, (0, 0, "", 0))[1]) / tick if pid not in mine else 0
                if spent > 0.02:
                    self.seconds += spent
                    self.worst[name] = self.worst.get(name, 0) + spent
            before = now

    def verdict(self):
        """Cores that others used on average, the busiest of them, and the share of the machine that the provider took."""
        self.off = True
        a, b = self.steal, self.stolen()
        busiest = sorted(self.worst.items(), key=lambda x: -x[1])[:3]
        return self.seconds / (time.time() - self.began), busiest, (b[0] - a[0]) / max(1, b[1] - a[1])


class Push(rx.Camera):
    def __init__(self, cam, sent, url):
        threading.Thread.__init__(self, daemon=True)
        self.cam, self.off = cam, False
        hz = rx.CAMS[cam]
        self.p = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-f", "rawvideo", "-pix_fmt", "gray", "-s", f"{rx.W}x{rx.H}", "-r", str(rx.FPS), "-i", "pipe:0",
                                   "-re", "-f", "lavfi", "-i", f"aevalsrc=0.2*sin(2*PI*{hz}*t)|0.2*sin(2*PI*{hz}*t):s=48000",
                                   "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-crf", "16", "-g", "15", "-pix_fmt", "yuv420p", "-c:a", "aac", "-b:a", "160k",
                                   "-f", sent, url], stdin=subprocess.PIPE, stderr=open(f"{rx.WORK}/cam{cam}.log", "a"))
        self.start()


class Daemon(rx.Daemon):
    def launch(self):
        self.rtmp, self.srt = rx.ports(2)
        whole = json.load(open(self.bundle + "/project.json"))
        for row in whole["project"]["inputs"]:
            net = row["kind"].get("NetworkStream", {}).get("config") if isinstance(row["kind"], dict) else None
            if row["id"]["value"] == RTMP:
                net.update(url=f"rtmp://127.0.0.1:{self.rtmp}/live", transport="Auto", mode="Listener", reconnect_attempts=1000)
            if row["id"]["value"] == SRT:
                net.update(url=f"srt://127.0.0.1:{self.srt}", transport="Auto", mode="Listener", passphrase=WORD, reconnect_attempts=1000, reconnect_delay_ms=200, jitter_ms=120)
        json.dump(whole, open(self.bundle + "/project.json", "w"))
        grant = f"{self.dir}/rtmp.json"
        with open(os.open(grant, os.O_CREAT | os.O_WRONLY, 0o600), "w") as f:
            json.dump({"version": 1, "port": self.rtmp, "publishers": [{"input": RTMP, "app": "live", "key_sha256": hashlib.sha256(KEY.encode()).hexdigest(), "channels": 2}]}, f)
        a = self.args
        for flag in ("--allow-replay", "--replay-dir", "--replay-export-dir", "--replay-music-dir", "--replay-audio", "--record-direct"):
            i = a.index(flag)
            del a[i:i + 2]
        while "--allow-network-input" in a:
            i = a.index("--allow-network-input")
            del a[i:i + 2]
        a += ["--rtmp-publishers", grant, "--srt-input", f"{SRT}=listener:127.0.0.1:{self.srt}"]
        env = dict(os.environ, HOME=f"{self.dir}/home", FREEMIX_ADMIN_TOKEN=rx.TOKEN, FREEMIX_OPERATOR_TOKEN=rx.OPERATOR, FREEMIX_VIEWER_TOKEN="v" * 64)
        self.p = subprocess.Popen(a, stdin=subprocess.DEVNULL, stdout=open(self.log, "a"), stderr=subprocess.STDOUT, env=env)
        end = time.time() + 60
        while self.cli("stats").returncode != 0:
            if self.p.poll() is not None or time.time() > end:
                print(open(self.log).read()[-2500:], self.last.stderr[-500:])
                raise SystemExit("the daemon did not start")
            time.sleep(0.1)


def judge(name, d, cam, kind):
    path = f"{d.dir}/rec/cam{cam}.mp4"
    n = [x[1] if x else None for x in rx.file_numbers(path)]
    first = next((i for i, x in enumerate(n) if x is not None), len(n)) + SETTLED
    steps = [(i, b - a) for i, (a, b) in enumerate(zip(n[first:], n[first + 1:])) if a is not None and b is not None]
    odd = [(i, s) for i, s in steps if s != 1]
    # A repeat and a skip within three pictures of each other.
    pairs = sum(j - i <= 3 and sorted((a, b)) == [0, 2] for (i, a), (j, b) in zip(odd, odd[1:]))
    most = max((s for _, s in steps), default=0)
    heard = rx.sound(path)[first * 1600:]
    blocks = [sum(v * v for v in heard[i:i + 960]) / 960 for i in range(0, len(heard) - 960, 960)]
    still = sum(b < 0.005 for b in blocks)
    good = len(steps) >= 400 and pairs <= 3 and 0 < most <= 2 and still == 0
    rx.check(f"start {name}, {kind}: the pictures run evenly and the tone never stops", good,
             f"{len(steps)} steps, {sum(s == 0 for _, s in odd)} repeats, {sum(s > 1 for _, s in odd)} skips, {pairs} pairs of both, "
             f"largest step {most}; {still} of {len(blocks)} blocks of 20 ms silent; first odd steps {odd[:6]}")
    if len(steps) < 400:
        print(open(f"{rx.WORK}/cam{cam}.log").read()[-400:], open(d.log).read()[-700:])


def start(name):
    d, cams = Daemon(name), []
    try:
        time.sleep(1)
        cams = [Push(RTMP, "flv", f"rtmp://127.0.0.1:{d.rtmp}/live/{KEY}"),
                Push(SRT, "mpegts", f"srt://127.0.0.1:{d.srt}?mode=caller&transtype=live&passphrase={WORD}")]
        time.sleep(SECONDS)
        r = d.cli("stats", "--json")
        rows = {x["metric"]: x.get("value") for x in json.loads(r.stdout)["rows"]} if r.returncode == 0 else {}
        rx.check(f"start {name}: the daemon ends in order", d.stop() == 0)
    finally:
        for c in cams:
            c.stop()
        if d.p.poll() is None:
            d.p.kill()
    judge(name, d, RTMP, "RTMP")
    judge(name, d, SRT, "SRT")
    return {k: v for k, v in rows.items() if k.startswith("show.")}


def main():
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    around = Neighbours()
    for i in range(STARTS):
        print("  the show:", start(str(i + 1)))
    cores, busiest, steal = around.verdict()
    print(f"  others used {cores:.2f} cores {busiest}, the provider took {steal:.1%}")
    why = []
    if os.environ.get("FM_BUILD") != "release":
        why.append("nobody said that this daemon is a release build (FM_BUILD=release), and a development build is too slow to judge by")
    if cores > 0.25:
        why.append(f"the machine was not alone: others used {cores:.2f} cores")
    if why:
        print("NO VERDICT: " + "; ".join(why))
        return 75
    return 1 if rx.FAILED else 0


if __name__ == "__main__":
    sys.exit(main())
