"""What guests get back over WebRTC and what it costs: pictures a second, size, bitrate and delay in real Chromium guests,
the show's frame clock and the CPU of each thread, with 0, 1, 4 and 8 of them.

The clip on Program carries its own frame number as a row of cells. The page reads it from every picture it shows. The
monitor's picture says which frame of the show has which number, and the daemon's own count of frames says when that was."""
import http.client, json, os, re, ssl, subprocess, sys, threading, time

from rtc_lib import *
from rtc_daemon import devices

CANVAS = tuple(map(int, os.environ.get("FM_RTC_CANVAS", "640x360").split("x")))
FPS = int(os.environ.get("FM_RTC_FPS", "25"))
COUNTS = [int(n) for n in os.environ.get("FM_RTC_COUNTS", "0 1 4 8").split()]
SECONDS = int(os.environ.get("FM_RTC_SECONDS", "20"))
SETTLE = int(os.environ.get("FM_RTC_SETTLE", "25"))
JUDGE = os.environ.get("FM_RTC_JUDGE", "1") == "1"
CELLS, LOOP = 16, FPS * 20


def cells(k):
    """Lit, dark, twelve bits of the number, two of their sum."""
    bits = [k >> i & 1 for i in range(12)]
    return [1, 0] + bits + [sum(bits) & 1, sum(bits) >> 1 & 1]


def number(levels):
    bits = [v > 128 for v in levels]
    k = sum(b << i for i, b in enumerate(bits[2:14]))
    return k if cells(k) == [int(b) for b in bits] and k < LOOP else None


def clip(path):
    w, h = CANVAS
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "%dx1" % CELLS, "-r", str(FPS), "-i", "pipe:0",
                          "-f", "lavfi", "-i", "testsrc2=s=%dx%d:r=%d" % (w, h, FPS), "-f", "lavfi", "-i", "sine=f=1000:r=48000:d=20",
                          "-filter_complex", "[0]scale=%d:%d:flags=neighbor,format=yuv420p[n];[1][n]overlay=0:0:shortest=1,format=yuv420p[v]" % (w, h // 10 // 2 * 2),
                          "-map", "[v]", "-map", "2:a", "-c:v", "libx264", "-preset", "veryfast", "-tune", "fastdecode", "-g", str(FPS), "-b:v", "12M", "-c:a", "aac", "-t", "20", path], stdin=subprocess.PIPE)
    for k in range(LOOP):
        p.stdin.write(bytes(255 * b for b in cells(k)))
    p.stdin.close()
    if p.wait():
        raise Failed("cannot make the clip")


class Show(Studio):
    def shape(self, p):
        super().shape(p)
        os.makedirs(self.bundle + "/assets", exist_ok=True)
        clip(self.bundle + "/assets/numbers.mp4")
        row = json.loads(json.dumps(next(r for r in p["inputs"] if r["id"]["value"] == 1)))
        strip = json.loads(json.dumps(next(r for r in p["input_audio_strips"] if r["input"]["value"] == 1)))
        p["inputs"].append(dict(row, id={"value": 30}, name="Numbers", kind={"Media": {"asset_uri": "asset://numbers.mp4", "playback": {"end_action": "Loop"}}}))
        p["input_audio_strips"].append(dict(strip, input={"value": 30}))
        p["main_mix"].update(desired_program={"value": 30}, desired_preview={"value": 1})

    def get(self, path):
        """Over one connection that is kept: the daemon counts new ones."""
        for last in (False, True):
            try:
                if getattr(self, "line", None) is None:
                    self.line = http.client.HTTPSConnection("127.0.0.1", self.web, timeout=10, context=ssl.create_default_context(cafile=self.ca))
                self.line.request("GET", path, headers={"Authorization": "Bearer " + self.keys["OPERATOR"]})
                r = self.line.getresponse()
                body = r.read()
                if r.status != 200:
                    raise Failed("%s: %d %s" % (path, r.status, body[:200]))
                return body, r.headers
            except (OSError, http.client.HTTPException):
                self.line = None
                if last:
                    raise

    def frame(self):
        return int(re.search(rb'"(?:current_)?frame":(\d+)', self.get("/api/status")[0]).group(1))

    def start_of(self, seconds=3):
        """When frame 0 would have been, by the earliest sight of any frame."""
        best, end = 1e18, time.time() + seconds
        while time.time() < end:
            n = self.frame()
            best = min(best, time.time() - n / FPS)
        return best

    def pairing(self):
        """Which number the clip had in frame 0 of the show, by one picture."""
        for _ in range(8):
            png, head = self.get("/api/monitor/program")
            raw = subprocess.run(["ffmpeg", "-v", "error", "-i", "-", "-vf", "crop=iw:ih/20:0:ih/40,scale=%d:1:flags=area,format=gray" % (CELLS * 4), "-f", "rawvideo", "-"], input=png, capture_output=True).stdout
            k = number([(raw[4 * i + 1] + raw[4 * i + 2]) / 2 for i in range(CELLS)]) if len(raw) == CELLS * 4 else None
            if k is not None:
                return (k - int(head["X-FreeMix-Frame"])) % LOOP
            time.sleep(0.2)
        raise Failed("no number on the monitor's picture")


READER = """(()=>{const v=document.getElementById('return'),c=document.createElement('canvas');c.width=64;c.height=1;
const x=c.getContext('2d',{willReadFrequently:true});globalThis.__seen=[];
const step=(now,m)=>{const w=m.width,h=m.height;x.drawImage(v,0,h/40,w,h/20,0,0,64,1);const d=x.getImageData(0,0,64,1).data,l=[];
for(let i=0;i<16;i++)l.push((d[16*i+4]+d[16*i+8])>>1);__seen.push([performance.timeOrigin+m.expectedDisplayTime,w,h,l]);v.requestVideoFrameCallback(step);};
v.requestVideoFrameCallback(step);return true;})()"""
STATS = """(async()=>{const o={};for(const s of (await __peers.at(-1).getStats()).values())if(s.type==='inbound-rtp'&&s.kind==='video')
Object.assign(o,{at:s.timestamp,bytes:s.bytesReceived,decoded:s.framesDecoded,dropped:s.framesDropped,freezes:s.freezeCount,frozen:s.totalFreezesDuration,wait:s.jitterBufferDelay,out:s.jitterBufferEmittedCount,lost:s.packetsLost,keys:s.keyFramesDecoded});return o;})()"""

# Tries what a mode of least delay would give: 1 asks the buffers for it, 2 also gives up lip sync.
LOW = {"1": "(()=>{for(const r of __peers.at(-1).getReceivers())r.jitterBufferTarget=0;return 'both';})()",
       "2": "(()=>{const p=__peers.at(-1),v=document.getElementById('return');for(const r of p.getReceivers())r.jitterBufferTarget=0;v.srcObject=new MediaStream([p.getReceivers().find(r=>r.track.kind==='video').track]);v.play();return 'picture alone';})()",
       }.get(os.environ.get("FM_RTC_LOW"))


def threads(pid):
    out = {}
    for t in os.listdir("/proc/%d/task" % pid):
        try:
            rest = open("/proc/%d/task/%s/stat" % (pid, t)).read().rsplit(") ", 1)[1].split()
        except OSError:
            continue
        out[int(t)] = (int(rest[11]) + int(rest[12])) / TICK
    return out


def role(pid):
    """What a child of the daemon does, by its words."""
    try:
        words = open("/proc/%d/cmdline" % pid).read().split("\0")
    except OSError:
        return "gone"
    text = " ".join(words)
    if "ffmpeg" not in words[0]:
        return os.path.basename(words[0]) or "?"
    kind = ("sound to a guest" if "wav" in words and "libopus" in text else "sound from a guest" if "s16le" in words else "picture to guests" if "expr:eq(mod" in text
            else "picture from a guest" if "ivf" in words else "other FFmpeg")
    return kind


def mid(values, share=0.5):
    values = sorted(values)
    return values[min(int(len(values) * share), len(values) - 1)] if values else float("nan")


held, bad = [], []


def expect(good, text):
    if not good and JUDGE:
        bad.append(text)
        print("  BAD  " + text, flush=True)


def main():
    try:
        (eyes, mouth), _ = devices()
        studio = Show("return", list(range(11, 19)))
        held.append(studio.stop)
        studio.cli("guest", "open", role="ADMIN")
        browser = Chromium("return", studio.ca, eyes, mouth)
        held.append(browser.close)
        guests = []

        def rows():
            return json.loads(studio.cli("stats", "--json"))["rows"]

        def measure(n):
            time.sleep(SETTLE if n else 5)
            for g in guests:
                if LOW and not g.read:
                    print("  info    buffers asked to be least: %s" % g.page.run(LOW), flush=True)
                g.page.run("__seen=[],0") if g.read else g.page.run(READER)
                g.read = True
            zero, pair = studio.start_of(), studio.pairing()
            pid = studio.child.pid
            a, tree, stats, first = threads(pid), studio.tree(), [g.page.run(STATS) for g in guests], rows()
            for g in guests:
                g.page.run("__seen=[],0")
            begin = time.monotonic()
            time.sleep(SECONDS)
            b, after, last = threads(pid), studio.tree(), rows()
            took = time.monotonic() - begin
            seen, ends = [g.page.run("__seen") for g in guests], [g.page.run(STATS) for g in guests]
            slip = (studio.pairing() - pair + LOOP // 2) % LOOP - LOOP // 2
            if slip:
                print("  NOTE with %d guests the clip moved by %d frames against the show" % (n, slip), flush=True)
            # Only the delay is counted from it.
            expect(not slip or not guests, "the clip and the show stay together")
            value = lambda rows, name: next((r.get("value") for r in rows if r["metric"] == name), None)
            late = value(last, "show.late") - value(first, "show.late"), value(last, "show.skipped") - value(first, "show.skipped")
            own = 100 * (after[pid][1] - tree[pid][1]) / took
            kids = {p: r for p, r in after.items() if p != pid}
            below = 100 * sum(r[1] - tree.get(p, (0, 0))[1] for p, r in kids.items()) / took
            kinds = [r[0] for r in kids.values()]
            print("  info %d guests | daemon %.1f%%, its FFmpeg %.1f%% of one CPU, %d FFmpeg | tick work p50 %s p99 %s most %s of %s us, jitter p99 %s us, late %d skipped %d" % (
                n, own, below, sum(k.startswith("ffmpeg") for k in kinds), *(value(last, "show." + k) for k in ("work_p50", "work_p99", "work_max", "budget", "jitter_p99")), *late), flush=True)
            shares = {}
            for p, row in kids.items():
                many = shares.setdefault(role(p), [0, 0.0, 0.0])
                many[0] += 1
                many[1] += 100 * (row[1] - tree.get(p, (0, 0))[1]) / took
                many[2] += row[2]
            print("  info    children: " + "; ".join("%d x %s %.1f%% (%.1f%% each), %.0f MiB" % (many[0], kind, many[1], many[1] / many[0], many[2]) for kind, many in sorted(shares.items())), flush=True)
            busy = sorted(((100 * (b[t] - a.get(t, 0)) / took, t) for t in b), reverse=True)[:5]
            print("  info    threads: " + ", ".join("%s%d %.1f%%" % ("show " if t == pid else "", t, c) for c, t in busy), flush=True)
            steps = ["%s %s %s" % (r["metric"][13:], r.get("subject", ""), r.get("value")) for r in last if r["metric"].startswith("guest.return.")]
            if steps:
                print("  info    encoders: " + "; ".join(steps), flush=True)
            for g, pictures, s, e in zip(guests, seen, stats, ends):
                span = (e["at"] - s["at"]) / 1000
                fps, kbps = (e["decoded"] - s["decoded"]) / span, (e["bytes"] - s["bytes"]) * 8 / span / 1000
                sizes = sorted({(p[1], p[2]) for p in pictures})
                known = [(at / 1000, number(l)) for at, _, _, l in pictures]
                read = [(at, k) for at, k in known if k is not None]
                lags = [((at - zero) * FPS - (k - pair)) % LOOP / FPS * 1000 for at, k in read]
                gaps = [(y[0] - x[0]) for x, y in zip(pictures, pictures[1:])]
                print("  info    %s: %.2f pictures/s, %s, %.0f kbit/s, delay median %.0f p95 %.0f most %.0f ms (%d of %d read), longest gap %.0f ms, freezes %d, dropped %d, lost %d, jitter buffer %.0f ms" % (
                    g.name, fps, " ".join("%dx%d" % x for x in sizes), kbps, mid(lags), mid(lags, .95), max(lags, default=0), len(read), len(pictures), max(gaps, default=0), e["freezes"] - s["freezes"], e["dropped"] - s["dropped"], e["lost"] - s["lost"],
                    1000 * (e["wait"] - s["wait"]) / max(e["out"] - s["out"], 1)), flush=True)
                want = min(FPS, 30)
                expect(fps >= want * .95, "%s gets %d pictures/s" % (g.name, want))
                expect(sizes and min(sizes)[1] >= min(720, CANVAS[1]), "%s gets 720 lines" % g.name)
                expect(len(read) >= len(pictures) * .95 and pictures, "%s's numbers can be read" % g.name)
            expect(late == (0, 0), "no frame of the show is late or left out with %d guests" % n)

        for n in COUNTS:
            while len(guests) < n:
                one = Guest(studio, browser, "Guest %d" % (len(guests) + 1))
                one.enter(11 + len(guests))
                wait("over WebRTC", 10, lambda: one.look()["state"] == "connected", 0.2)
                one.read = False
                guests.append(one)
            measure(n)
        if bad:
            raise Failed("%d expectations" % len(bad))
        print("PASS return", flush=True)
    except Failed as e:
        print("FAIL return: %s" % e, flush=True)
        bad.append("failed")
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as e:
                print("  cleanup:", e)
    return 1 if bad else 0


if __name__ == "__main__":
    sys.exit(main())
