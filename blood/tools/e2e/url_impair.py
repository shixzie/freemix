"""Plays every transport through a bad network and judges what the reader said. See url_impair.sh."""
import re, signal, statistics, subprocess, sys, threading, time
from url_lib import *

probe, work = sys.argv[1], sys.argv[2]
only = sys.argv[3].split(",") if len(sys.argv) > 3 and sys.argv[3] else None
STALL, RETRY = 3000, 250          # the reader's policy here, in ms
SYNC_MS = 50                      # how far apart picture and sound may be, against the clean stream
RSS_MIB = 300                     # probe and FFmpeg together
SLOWEST_MS = 250                  # the longest one tick of the reader may take
CASES = ["clean", "loss1", "loss5", "jitter", "reorder", "blackout", "restart", "stalled"]
REASONS = "Stalled|Disconnected|Unreachable|NotFound|Decoder|UnsupportedMedia|MissingStream|Busy"

CONFIG = """
logLevel: warn
readTimeout: 60s
writeTimeout: 60s
writeQueueSize: 4096
rtspAddress: 127.0.0.1:8554
rtpAddress: 127.0.0.1:8000
rtcpAddress: 127.0.0.1:8001
rtmpAddress: 127.0.0.1:1935
hlsAddress: 127.0.0.1:8888
hlsAlwaysRemux: yes
hlsVariant: mpegts
hlsSegmentCount: 5
hlsSegmentDuration: 1s
srtAddress: 127.0.0.1:8890
webrtc: no
moq: no
paths:
  all_others:
    srtReadPassphrase: impaired-path
  # Media here keeps its sender's clock. Elsewhere the server dates it by its arrival, and what a stalled
  # sender catches up on then has picture and sound up to 0.5 s apart before any reader sees it.
  "~^clock-":
    useAbsoluteTimestamp: yes
"""

PASS = ("a", {"passphrase": "impaired-path"})
movie = f"{work}/av.mp4"
beep_flash(movie, 240)
play = FF + ["-re", "-i", movie, "-c", "copy"]


def to_server(name):
    if name.startswith("clock-"):
        # The one protocol whose sender tells the server the time of its media.
        return play + ["-pkt_size", "600", "-f", "rtsp", "-rtsp_transport", "tcp", f"rtsp://127.0.0.1:8554/{name}"]
    # Not over rtsp: FFmpeg packs 0.7 s of sound into one packet there and mediamtx dates it by its arrival.
    return play + ["-f", "flv", f"rtmp://127.0.0.1:1935/{name}"]


# name: (how the proxy listens, port behind it, sender, address with PORT, probe options, passphrase)
TRANSPORTS = {
    "rtsp-tcp": ("tcp", 8554, None, "rtsp://127.0.0.1:PORT/rtsp-tcp", ["--tcp"], None),
    "rtsp-udp": ("rtp", 8554, None, "rtsp://127.0.0.1:PORT/rtsp-udp", ["--udp"], None),
    "rtmp": ("tcp", 1935, None, "rtmp://127.0.0.1:PORT/rtmp", [], None),
    "hls": ("tcp", 8888, None, "http://127.0.0.1:PORT/hls/index.m3u8", [], None),
    "srt-caller": ("udp", 8890, None, "srt://127.0.0.1:PORT", [], "read:srt-caller"),
    "srt-listener": ("udp", 21900, "srt://127.0.0.1:PORT?mode=caller&passphrase=impaired-path&transtype=live", "srt://127.0.0.1:21900", ["--listen"], ""),
    "http-ts": ("tcp", 21910, "http://127.0.0.1:21910/live.ts", "http://127.0.0.1:PORT/live.ts", [], None),
    "udp-ts": ("udp", 21920, "udp://127.0.0.1:PORT?pkt_size=1316", "udp://127.0.0.1:21920", [], None),
    "rtp-ts": ("udp", 21930, "rtp://127.0.0.1:PORT?pkt_size=1316", "rtp://127.0.0.1:21930", [], None),
    "tcp-ts": ("tcp", 21940, "tcp://127.0.0.1:21940?listen=1", "tcp://127.0.0.1:PORT", [], None),
}


def run_case(name, case, url, options, net, sender):
    seconds = {"clean": 12, "blackout": 26, "restart": 22, "stalled": 28}.get(case, 16)
    if case in ("loss1", "loss5", "jitter", "reorder"):
        net.mode = case
    began = time.monotonic()
    child = subprocess.Popen([probe, url, str(seconds), "--retries", "1000", "--retry-ms", str(RETRY), "--stall-ms", str(STALL)] + options,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    lines, rss = [], [0]
    reader = threading.Thread(target=lambda: lines.extend(child.stdout), daemon=True)
    reader.start()

    def until(at):
        while time.monotonic() - began < at and child.poll() is None:
            rss[0] = max(rss[0], resident_kib(child.pid))
            time.sleep(0.25)

    # The fault begins once media has played for a while; the end of it is when recovery may start.
    ended = None
    if case in ("blackout", "restart", "stalled"):
        until(8)
        if case == "blackout":
            net.mode = "blackout"
            until(13)
            net.mode = "clean"
        elif case == "restart":
            sender.hold(True)
            until(10)
            sender.hold(False)
        else:
            sender.signal(signal.SIGSTOP)
            until(17)
            sender.signal(signal.SIGCONT)
        ended = (time.monotonic() - began) * 1000
    until(seconds + 8)
    hung = child.poll() is None
    if hung:
        child.kill()
    reader.join(5)
    net.mode = "clean"
    return "".join(lines), hung, rss[0] / 1024, ended


def judge(name, case, text, hung, rss, ended, base):
    bad = []
    m = re.search(r"end ms=(\d+) ticks=(\d+) images=(\d+) dropped=(\d+) underruns=(\d+) reconnects=(\d+) slowest_ms=(\d+) .*state=(.*)", text)
    if hung or not m:
        return None, f"{name} {case}: no answer\n{text[-600:]}", False
    ms, ticks, images, dropped, underruns, reconnects, slowest = map(int, m.groups()[:7])
    syncs = [(int(a), int(b)) for a, b in re.findall(r"t=(\d+)ms sync=(-?\d+)ms", text)]
    plays = [int(a) for a in re.findall(r"t=(\d+)ms Playing", text)]
    reasons = sorted(set(re.findall(r"Recovering SourceError\.(\w+)", text)))
    first = plays[0] if plays else ms
    back = None
    if ended is not None:
        if base is None:
            base = statistics.median([o for t, o in syncs if t < 8000] or [0])
        syncs = [x for x in syncs if x[0] > ended + 500]
        later = [p for p in plays if p >= ended - 300]
        broke = bool(re.search(r"Recovering", text))
        # A path that outlived the fault never left Playing for good.
        back = max(0, later[0] - ended) if later else (0 if syncs else None)
        if back is None:
            bad.append("never came back")
        else:
            # The longest wait the policy may still have to sit out, then opening the stream.
            limit = RETRY * 2 ** min(5, max(0, reconnects - 1)) + STALL + 4000
            if back > limit:
                bad.append(f"back after {back:.0f} ms, policy allows {limit}")
        if case in ("restart", "stalled") and not reasons and broke:
            bad.append("no typed reason")
    if re.search(r"Failed", text):
        bad.append("gave up")
    offs = [s for _, s in syncs]
    mid = statistics.median(offs) if offs else None
    if mid is None:
        bad.append("no beep met its flash")
    # One mark may straddle damage; most may not.
    elif base is not None and (abs(mid - base) > SYNC_MS or sum(abs(o - base) > SYNC_MS for o in offs) > len(offs) / 4):
        bad.append(f"sync {offs}")
    elif base is None and abs(mid) > SYNC_MS:
        bad.append(f"sync {offs}")
    if ended is None and ticks < (ms - first) * 30 / 1000 * {"loss5": 0.5, "loss1": 0.7}.get(case, 0.8):
        bad.append("too little media")
    if rss > RSS_MIB:
        bad.append("memory")
    if slowest > SLOWEST_MS:
        bad.append("a tick blocked")
    line = (f"{'FAIL' if bad else 'PASS'} {name} {case}: first={first}ms ticks={ticks} " + (f"back={back:.0f}ms " if back is not None else "")
        + f"reconnects={reconnects} sync={mid}ms worst={max(offs, key=lambda o: abs(o - (base or 0))) if offs else None}ms/{len(offs)} "
        + f"rss={rss:.0f}MiB slowest={slowest}ms reasons={','.join(reasons) or '-'}" + (" <- " + "; ".join(bad) if bad else ""))
    if bad:
        line += "\n    " + "\n    ".join([l for l in text.splitlines() if "sync" not in l][-14:])
    return mid, line, not bad


def transport(name, index, results):
    kind, behind, out, url, options, secret = TRANSPORTS[name]
    port, net = 21000 + index, Net()
    if kind == "udp":
        udp_proxy(net, port, behind)
    else:
        tcp_proxy(net, port, behind, kind == "rtp")
    if secret is not None:
        path = f"{work}/{name}.json"
        with open(path, "w") as f:
            f.write('{"passphrase":"impaired-path"' + (f',"stream_id":"{secret}"' if secret else "") + "}")
        options = options + ["--secret", path]
    log = open(f"{work}/{name}.log", "w")
    if out is None:
        args = to_server(name)
    else:
        args = play + ["-f", "rtp_mpegts" if name == "rtp-ts" else "mpegts"] + (["-listen", "1"] if name == "http-ts" else []) + [out.replace("PORT", str(port))]
    base, good = None, True
    for case in CASES:
        # Every case starts with a fresh sender, so none runs out of film.
        # The server passes media with a clock on only after the sender's second report, some 10 s in.
        clocked = name.startswith("rtsp") and case == "stalled"
        sender = Sender(to_server("clock-" + name) if clocked else args, log)
        time.sleep(15 if clocked else 6 if name == "hls" else 2)
        got = run_case(name, case, url.replace("PORT", str(port)).replace("/rtsp-", "/clock-rtsp-" if clocked else "/rtsp-"), options, net, sender)
        sender.stop()
        mid, line, ok = judge(name, case, *got, None if clocked else base)
        if case == "clean":
            base = mid
        good = good and ok
        results.append((name, ok))
        print(line, flush=True)
        time.sleep(1)


unknown = [n for n in only or [] if n not in TRANSPORTS]
if unknown:
    sys.exit(f"url_impair: no such transport: {', '.join(unknown)}. There are {', '.join(TRANSPORTS)}")
mtx = server(work, CONFIG)
results, threads = [], []
try:
    for i, name in enumerate(TRANSPORTS):
        if only and name not in only:
            continue
        threads.append(threading.Thread(target=transport, args=(name, i, results)))
        threads[-1].start()
    for t in threads:
        t.join()
finally:
    mtx.kill()
passed = sum(ok for _, ok in results)
print(f"url_impair: {passed}/{len(results)} cases passed")
sys.exit(0 if passed == len(results) == len(threads) * len(CASES) else 1)
