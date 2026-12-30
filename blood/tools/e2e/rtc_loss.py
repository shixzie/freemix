"""A guest on a bad line: packets lost at random and in bursts, and late ones, both ways. See rtc_loss.sh.

Real daemon, real Chromium, and between them the routers of rtc_nat.py whose line is the kernel's netem.
  return  what the guest sees and hears of the studio: pictures by the browser, the sound as it leaves the browser
  camera  what the show has of the guest: pictures and sound of the recorded Program"""
import os, re, signal, struct, subprocess, sys, time
from program_film import whole_film

os.environ.setdefault("FM_RTC_CANVAS", "1920x1080")
os.environ.setdefault("FM_RTC_FPS", "30")
from rtc_lib import *
import rtc_nat as nat
from rtc_return import CELLS, READER, Show, cells, mid, number

SETTLE, SPAN = 6, float(os.environ.get("FM_RTC_SPAN", "15"))
JUDGE = os.environ.get("FM_RTC_JUDGE", "1") != "0"
LINES = [  # name, percent lost, packets lost in a row on average (0: at random), jitter in ms, pictures a second wanted
    ("no loss", 0, 0, 0, 29), ("2 %", 2, 0, 0, 29), ("5 %", 5, 0, 0, 29), ("10 %", 10, 0, 0, 25), ("5 % in bursts", 5, 4, 0, 29), ("10 % in bursts", 10, 4, 0, 25),
    ("5 %, jitter", 5, 0, 50, 29), ("5 % in bursts, jitter", 5, 4, 50, 25), ("10 %, jitter", 10, 0, 50, 25), ("5 % after that", 5, 0, 0, 29), ("no loss again", 0, 0, 0, 29)]
ONLY = os.environ.get("FM_RTC_LINES")
if ONLY:
    LINES = [LINES[int(i)] for i in ONLY.split(",")]
RTT = int(os.environ.get("FM_RTC_DELAY", "20"))  # each way, ms
SAMPLE = """(async()=>{const o={now:performance.timeOrigin+performance.now()};for(const s of (await __peers.at(-1).getStats()).values()){
if(s.type==='inbound-rtp'&&s.kind==='video')Object.assign(o,{bytes:s.bytesReceived,frames:s.framesDecoded,h:s.frameHeight,nack:s.nackCount,pli:s.pliCount,again:s.retransmittedPacketsReceived||0,fec:s.fecPacketsReceived||0,freezes:s.freezeCount,lost:s.packetsLost,held:s.jitterBufferDelay,out:s.jitterBufferEmittedCount,keys:s.keyFramesDecoded});
if(s.type==='inbound-rtp'&&s.kind==='audio')Object.assign(o,{made:s.concealedSamples,silent:s.silentConcealedSamples,events:s.concealmentEvents,aheld:s.jitterBufferDelay,aout:s.jitterBufferEmittedCount,alost:s.packetsLost});
if(s.type==='outbound-rtp'&&s.kind==='video'&&s.bytesSent>0)Object.assign(o,{up:s.bytesSent,uh:s.frameHeight,sent:s.framesSent,upagain:s.retransmittedPacketsSent,upnack:s.nackCount,uppli:s.pliCount,limit:s.qualityLimitationReason});
}return o;})()"""


def line(loss, burst, jitter):
    """Both ways. A line with jitter also changes the order of packets, as netem does it."""
    for space, dev in (("net", "routerg"), ("routerg", "wan")):
        words = ["delay", "%dms" % (RTT + jitter)] + (["%dms" % jitter] if jitter else [])
        if loss and burst:
            leave = 100.0 / burst
            words += ["loss", "gemodel", "%.3f%%" % (leave * loss / (100 - loss)), "%.3f%%" % leave]
        elif loss:
            words += ["loss", "random", "%g%%" % loss]
        nat.ip(space, "tc", "qdisc", "replace", "dev", dev, "root", "netem", "limit", "20000", *words)


def numbered_camera(path):
    """1280x720 at 30, whose top tenth says which picture it is, of 90."""
    p = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-s", "%dx1" % CELLS, "-r", "30", "-i", "pipe:0", "-f", "lavfi", "-i", "testsrc2=s=1280x720:r=30",
                          "-filter_complex", "[0]scale=1280:72:flags=neighbor,format=yuv420p[n];[1][n]overlay=0:0:shortest=1,format=yuv420p[v]", "-map", "[v]", path], stdin=subprocess.PIPE)
    for k in range(90):
        p.stdin.write(bytes(255 * b for b in cells(k)))
    p.stdin.close()
    if p.wait():
        raise Failed("cannot make the camera")


def dips(levels, step_ms, loud, most_ms):
    """Holes in a sound that should go on: (how many, all of them in ms, the longest). Longer ones than `most_ms` are its own pauses."""
    found, run, before = [], 0, False
    for v in levels:
        if v < loud / 2:
            run += 1
            continue
        if run and before and run * step_ms <= most_ms:
            found.append(run * step_ms)
        run, before = 0, True
    return len(found), sum(found), max(found, default=0)


def machine():
    """(busy, stolen, all) CPU time of this machine so far."""
    with open("/proc/stat") as f:
        v = list(map(int, f.readline().split()[1:9]))
    return sum(v) - v[3] - v[4], v[7], sum(v)


def place(held, name):
    nat.networks(())
    held.append(nat.clear)
    nat.out_there()
    eyes, mouth = WORK + "/eyes.y4m", WORK + "/mouth.wav"
    numbered_camera(eyes)
    voice(mouth, 400)
    line(0, 0, 0)
    with nat.inside("studio"):
        studio = Show(name, [11], extra=["--guest-rtc-public", nat.OUTSIDE], rtc="10.1.0.2", web="10.1.0.2")
        held.append(lambda: nat.in_studio(studio.stop))
        nat.forward("tcp", studio.web)
        nat.forward("udp", studio.rtc)
        studio.cli("guest", "open", role="ADMIN")
        with nat.inside("guest"):
            browser = Chromium(name, studio.ca, eyes, mouth, studio=nat.OUTSIDE)
        held.append(browser.close)
        guest = Guest(studio, browser, "Ana")
        guest.enter(11)
    nat.connected(guest)
    return studio, guest


def back(held):
    from rtc_mute import Ear
    ear = Ear()
    held.append(ear.child.kill)
    _, guest = place(held, "return")
    guest.page.run(READER)
    wait("the tone is heard", 20, lambda: len([1 for _, v in ear.loud(time.time() - 1) if v > 0.02]) > 150, 0.2)
    time.sleep(12)
    good = []
    for name, loss, burst, jitter, want in LINES:
        line(loss, burst, jitter)
        time.sleep(SETTLE)
        a, start = guest.page.run(SAMPLE), time.time()
        time.sleep(SPAN)
        b, end = guest.page.run(SAMPLE), time.time()
        d = lambda key: b.get(key, 0) - a.get(key, 0)
        seconds = d("now") / 1000
        seen = [p[0] / 1000 for p in guest.page.run("__seen") if a["now"] <= p[0] <= b["now"]]
        gap = 1000 * max((y - x for x, y in zip([a["now"] / 1000] + seen, seen + [b["now"] / 1000])), default=seconds)
        heard = [v for at, v in ear.loud(start) if at <= end]
        n, total, longest = dips(heard, 5, mid(heard), 5000)
        print("  back %-22s %4.1f pictures/s at %4sp, longest gap %4.0f ms, freezes %d, %4.0f kbit/s, buffer %3.0f ms, again %d, asked %d, PLI %d, keys %d, FEC %d | sound: %d holes, %d ms, longest %d ms; made up %.1f %%, buffer %.0f ms" % (
            name, d("frames") / seconds, b.get("h"), gap, d("freezes"), d("bytes") * 8 / 1000 / seconds, 1000 * d("held") / max(d("out"), 1), d("again"), d("nack"), d("pli"), d("keys"), d("fec"),
            n, total, longest, d("made") / 480 / seconds, 1000 * d("aheld") / max(d("aout"), 1)), flush=True)
        good.append((name, d("frames") / seconds, want, gap, longest))
    if JUDGE:
        for name, fps, want, gap, longest in good:
            check("%s: at least %d pictures/s" % (name, want), fps >= want, "%.1f" % fps)
            check("%s: never 500 ms without a picture" % name, gap <= 500, "%.0f ms" % gap)
            check("%s: no hole in the sound longer than 40 ms" % name, longest <= 40, "%d ms" % longest)


def camera_way(held):
    studio, guest = place(held, "camera")
    nat.in_studio(lambda: studio.take(11))
    time.sleep(12)
    nat.in_studio(lambda: studio.cli("record", "start", "--wait"))
    began, marks, rows = time.time(), [], []
    for name, loss, burst, jitter, _ in LINES:
        line(loss, burst, jitter)
        time.sleep(SETTLE)
        a, start, was = guest.page.run(SAMPLE), time.time(), machine()
        time.sleep(SPAN)
        b, now = guest.page.run(SAMPLE), machine()
        print("  info %-22s the machine: %.0f %% busy, %.1f %% stolen" % (name, 100 * (now[0] - was[0]) / (now[2] - was[2]), 100 * (now[1] - was[1]) / (now[2] - was[2])), flush=True)
        marks.append((name, start - began, time.time() - began))
        rows.append((a, b))
    line(0, 0, 0)
    nat.in_studio(lambda: studio.cli("record", "stop", "--wait"))
    time.sleep(1)
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", whole_film(studio.record), "-map", "0:v:0", "-vf", "fps=30,crop=iw:ih/20:0:ih/40,scale=%d:1:flags=area,format=gray" % (CELLS * 4), "-f", "rawvideo", "-"], capture_output=True).stdout
    shown = [number([(raw[at + 4 * i + 1] + raw[at + 4 * i + 2]) / 2 for i in range(CELLS)]) for at in range(0, len(raw) - CELLS * 4 + 1, CELLS * 4)]
    pcm = subprocess.run(["ffmpeg", "-v", "error", "-i", studio.record, "-map", "0:a:0", "-f", "s16le", "-ac", "1", "-ar", "16000", "-"], capture_output=True).stdout
    pcm = struct.unpack("<%dh" % (len(pcm) // 2), pcm)
    good = []
    for (name, start, end), (a, b), (_, _, _, _, want) in zip(marks, rows, LINES):
        d = lambda key: (b.get(key) or 0) - (a.get(key) or 0)
        seconds = d("now") / 1000
        part = shown[int(start * 30):int(end * 30)]
        changes, last, since, longest, broken = 0, None, 0, 0, 0
        for k in part:
            broken += k is None
            since += 1
            if k is not None and k != last:
                changes, longest, last, since = changes + 1, max(longest, since), k, 0
        longest = max(longest, since)
        levels = [max(map(abs, pcm[i:i + 160]), default=0) for i in range(int(start * 16000), min(int(end * 16000), len(pcm)), 160)]
        loud = sorted(levels)[int(len(levels) * 0.7)] if levels else 0
        n, total, hole = dips(levels, 10, loud, 300)
        print("  show %-22s %4.1f new pictures/s, longest the same %4.0f ms, unreadable %d of %d | browser: %4.0f kbit/s %sp, %.1f pictures/s, again %d, asked %d, PLI %d, limited by %s | voice: %d holes, %d ms, longest %d ms" % (
            name, changes / max(len(part) / 30, 0.1), longest * 1000 / 30, broken, len(part), d("up") * 8 / 1000 / seconds, b.get("uh"), d("sent") / seconds, d("upagain"), d("upnack"), d("uppli"), b.get("limit"), n, total, hole), flush=True)
        good.append((name, changes / max(len(part) / 30, 0.1), longest * 1000 / 30, hole))
    if JUDGE:
        for name, fps, longest, hole in good:
            check("%s: the guest moves in the show" % name, fps >= 0.8 * good[0][1], "%.1f a second" % fps)
            check("%s: the guest never stands still for 500 ms" % name, longest <= 500, "%.0f ms" % longest)
            check("%s: no hole in the voice longer than 40 ms" % name, hole <= 40, "%d ms" % hole)


if __name__ == "__main__":
    held, way, code = [], sys.argv[1], 1
    try:
        {"return": back, "camera": camera_way}[way](held)
        code = 0
    except Failed as why:
        print("FAIL loss %s: %s" % (way, why), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS loss %s: %d checks" % (way, web_cdp.CHECKS[0]), flush=True)
    sys.exit(code)
