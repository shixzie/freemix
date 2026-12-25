"""A line that changes during a call: 4 Mbit/s, 800 kbit/s, 4 Mbit/s, and then 0, 5 and 0 % of the packets lost.

Real daemon, real Chromium, and between them the routers of rtc_nat.py with a queue of 200 ms. Judged by the browser's
own counters: how soon the studio's return and the guest's camera fit the line, how soon they are back, and the
longest time without a new picture."""
import collections, fcntl, mmap, os, random, select, signal, struct, sys, time

os.environ.setdefault("FM_RTC_CANVAS", "1920x1080")
os.environ.setdefault("FM_RTC_FPS", "30")
from rtc_lib import *
import rtc_nat as nat
from rtc_return import READER, Show

# Seconds: until the return, and the camera, fit a line that became narrow; until they fill it again; without a picture.
FIT_S, CAMERA_S, BACK_S, FREEZE_S = 5, 8, 20, 1.5
SAMPLE = """(async()=>{const o={now:performance.timeOrigin+performance.now()};for(const s of (await __peers.at(-1).getStats()).values()){
if(s.type==='inbound-rtp'&&s.kind==='video')Object.assign(o,{bytes:s.bytesReceived,frames:s.framesDecoded,w:s.frameWidth,h:s.frameHeight,lost:s.packetsLost,nack:s.nackCount,pli:s.pliCount,again:s.retransmittedPacketsReceived||0,freezes:s.freezeCount});
if(s.type==='outbound-rtp'&&s.kind==='video'&&s.bytesSent>0)Object.assign(o,{up:s.bytesSent,uw:s.frameWidth,uh:s.frameHeight,upframes:s.framesSent,target:s.targetBitrate});
if(s.type==='candidate-pair'&&s.nominated)Object.assign(o,{rtt:s.currentRoundTripTime,outgoing:s.availableOutgoingBitrate});}return o;})()"""


def busy_camera(path):
    ffmpeg("-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30:d=2", "-vf", "noise=alls=12:allf=t", "-pix_fmt", "yuv420p", path)


class Line:
    """The guest's line, where the net meets their router: a program of ours between two network devices, for few
    kernels have the traffic control for it. Each direction has the rate, a queue of 200 ms, and loss by chance."""
    QUEUE_S = 0.2

    def __init__(self):
        nat.ip("routerg", "ip", "link", "del", "wan")
        ends = [self.end("routerg", "wan"), self.end("net", "routerg")]
        nat.ip("net", "ip", "addr", "add", nat.TURN, "peer", nat.GUEST_OUTSIDE, "dev", "routerg")
        nat.ip("net", "ip", "link", "set", "routerg", "up")
        nat.ip("routerg", "ip", "addr", "add", nat.GUEST_OUTSIDE, "peer", nat.TURN, "dev", "wan")
        nat.ip("routerg", "ip", "link", "set", "wan", "up")
        nat.ip("routerg", "ip", "route", "add", "default", "via", nat.TURN)
        self.board = mmap.mmap(-1, 16)
        self.rate(0)
        self.loss(0)
        self.child = os.fork()
        if not self.child:
            try:
                self.carry(ends)
            finally:
                os._exit(1)
        for end in ends:
            os.close(end)

    def end(self, space, name):
        with nat.inside(space):
            f = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
            fcntl.ioctl(f, 0x400454CA, struct.pack("16sH", name.encode(), 0x1001))
        return f

    def rate(self, kbps):
        self.board[0:8] = struct.pack("d", kbps * 1000.0)

    def loss(self, percent):
        self.board[8:16] = struct.pack("d", percent / 100)

    def carry(self, ends):
        ways = [(ends[0], ends[1], collections.deque()), (ends[1], ends[0], collections.deque())]
        free = [0.0, 0.0]
        while True:
            now = time.monotonic()
            next_at = min([q[0][0] for _, _, q in ways if q], default=now + 0.05)
            for f in select.select(ends, [], [], max(0, next_at - now))[0]:
                k = ends.index(f)
                rate, loss = struct.unpack("dd", self.board[0:16])
                while True:
                    try:
                        packet = os.read(f, 65536)
                    except BlockingIOError:
                        break
                    now = time.monotonic()
                    if packet[9:10] == b"\x11" and random.random() < loss:
                        continue
                    start = max(now, free[k])
                    if rate and start - now > self.QUEUE_S:
                        continue
                    free[k] = start + (len(packet) * 8 / rate if rate else 0)
                    ways[k][2].append((free[k], packet))
            now = time.monotonic()
            for _, to, q in ways:
                while q and q[0][0] <= now:
                    try:
                        os.write(to, q.popleft()[1])
                    except OSError:
                        pass

    def close(self):
        os.kill(self.child, signal.SIGKILL)
        os.waitpid(self.child, 0)


def story(held):
    nat.networks(())
    held.append(nat.clear)
    nat.out_there()
    eyes, mouth = WORK + "/busy.y4m", WORK + "/busy.wav"
    busy_camera(eyes)
    voice(mouth, 400)
    line = Line()
    held.append(line.close)
    line.rate(4000)
    with nat.inside("studio"):
        studio = Show("line", [11], extra=["--guest-rtc-public", nat.OUTSIDE], rtc="10.1.0.2", web="10.1.0.2")
        held.append(lambda: nat.in_studio(studio.stop))
        nat.forward("tcp", studio.web)
        nat.forward("udp", studio.rtc)
        studio.cli("guest", "open", role="ADMIN")
        with nat.inside("guest"):
            browser = Chromium("line", studio.ca, eyes, mouth, studio=nat.OUTSIDE)
        held.append(browser.close)
        guest = Guest(studio, browser, "Ana")
        guest.enter(11)
    nat.connected(guest)
    guest.page.run(READER)
    rows, began = [], time.monotonic()

    def watch(seconds):
        end = time.monotonic() + seconds
        while time.monotonic() < end:
            rows.append(dict(guest.page.run(SAMPLE), t=time.monotonic() - began))
            time.sleep(0.25)

    def rate(name, at, span=1.0):
        """Kilobits a second over the last `span` before row `at`."""
        b = rows[at]
        a = next((r for r in reversed(rows[:at]) if b["t"] - r["t"] >= span), None)
        return (b[name] - a[name]) * 8 / (b["now"] - a["now"]) if a and name in a and name in b else 0

    def since(start, name, good):
        """Seconds from `start` until `good(rate)` holds for two seconds in a row."""
        first = None
        for i, r in enumerate(rows):
            if r["t"] < start + 0.5:
                continue
            if good(rate(name, i)):
                first = r["t"] if first is None else first
                if r["t"] - first >= 2:
                    return first - start
            else:
                first = None
        return None

    def average(name, start, end):
        a = next(r for r in rows if r["t"] >= start and name in r)
        b = [r for r in rows if r["t"] <= end and name in r][-1]
        return (b[name] - a[name]) * 8 / (b["now"] - a["now"])

    marks = {}
    def phase(name, seconds, change=lambda: None):
        change()
        marks[name] = (time.monotonic() - began, time.monotonic() - began + seconds)
        watch(seconds)
    phase("4 Mbit/s", 30)
    phase("800 kbit/s", 25, lambda: line.rate(800))
    phase("4 Mbit/s again", 35, lambda: line.rate(4000))
    phase("no loss", 10, lambda: line.rate(0))
    phase("5 % lost", 20, lambda: line.loss(5))
    phase("no loss again", 20, lambda: line.loss(0))
    seen = [p[0] / 1000 for p in guest.page.run("__seen")]
    offset = rows[0]["now"] / 1000 - rows[0]["t"]
    longest = {}
    for name, (start, end) in marks.items():
        inside = [t - offset for t in seen if start - 0.1 <= t - offset <= end]
        longest[name] = max((b - a for a, b in zip(inside, inside[1:])), default=end - start)
        last = [r for r in rows if r["t"] <= end][-1]
        mine = [r for r in rows if start <= r["t"] <= end]
        settled = end - min(10, (end - start) / 2)
        print("  info %-15s return %4.0f kbit/s %sx%s at %.1f pictures/s, camera %4.0f kbit/s %sx%s, round trip %.0f ms, lost %d, sent again %d, keyframes asked %d; longest gap %.2f s" % (
            name, average("bytes", settled, end), last.get("w"), last.get("h"), average("frames", settled, end) / 8 * 1000, average("up", settled, end), last.get("uw"), last.get("uh"),
            1000 * last.get("rtt", 0), mine[-1]["lost"] - mine[0]["lost"], mine[-1]["again"] - mine[0]["again"], mine[-1]["pli"] - mine[0]["pli"], longest[name]), flush=True)
        print("  info   each second: " + " ".join("%.0f" % rate("bytes", i) for i, r in enumerate(rows) if start <= r["t"] <= end and int(r["t"]) != int(rows[i - 1]["t"])), flush=True)
    narrow, wide = marks["800 kbit/s"][0], marks["4 Mbit/s again"][0]
    until = lambda name, start, good: (lambda s: (s, "after %.1f s" % s if s is not None else "never"))(since(start, name, good))
    top = average("bytes", marks["4 Mbit/s"][1] - 8, marks["4 Mbit/s"][1])
    check("with 4 Mbit/s the return is at least 720 lines", [r for r in rows if r["t"] < narrow][-1].get("h", 0) >= 720 and top > 1200, "%.0f kbit/s" % top)
    s, text = until("bytes", narrow, lambda v: 100 < v <= 800)
    check("the return fits 800 kbit/s within %d s" % FIT_S, s is not None and s <= FIT_S, text)
    s, text = until("up", narrow, lambda v: 100 < v <= 800)
    check("the camera fits 800 kbit/s within %d s" % CAMERA_S, s is not None and s <= CAMERA_S, text)
    s, text = until("bytes", wide, lambda v: v >= 1200)
    check("the return is above 1.2 Mbit/s again within %d s" % BACK_S, s is not None and s <= BACK_S, text)
    s, text = until("up", wide, lambda v: v >= 1200)
    check("the camera is above 1.2 Mbit/s again within %d s" % BACK_S, s is not None and s <= BACK_S, text)
    check("never longer than %.1f s without a new picture" % FREEZE_S, max(longest.values()) <= FREEZE_S, ", ".join("%s %.2f s" % kv for kv in longest.items()))
    lossy = marks["5 % lost"]
    check("with 5 % lost the return goes on", average("frames", lossy[0] + 3, lossy[1]) / 8 * 1000 >= 24, "%.1f pictures/s" % (average("frames", lossy[0] + 3, lossy[1]) / 8 * 1000))


if __name__ == "__main__":
    held, code = [], 1
    try:
        story(held)
        code = 0
    except Failed as why:
        print("FAIL line: %s" % why, flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS line: %d checks" % web_cdp.CHECKS[0], flush=True)
    sys.exit(code)
