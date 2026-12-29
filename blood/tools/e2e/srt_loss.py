"""The story of srt_loss.sh, on the show of srt_sync.py."""
import os, random, re, signal, subprocess, sys, time

import rtmp_reconnect as rr
import srt_sync as ss

LOSS, SEED = float(os.environ.get("SRT_LOSS", "5")), int(os.environ.get("SRT_SEED", "1"))
SECONDS, STILL = 30, 3.0
# The line is idle before the stream begins, and only an FFmpeg that stopped may be dropped here.
ss.LIMIT = 20000
PACKET, TOGETHER = 188, 7


def packets(path):
    with open(path, "rb") as f: whole = f.read()
    return [whole[i:i + PACKET] for i in range(0, len(whole), PACKET)]


def number(p): return (p[1] & 31) << 8 | p[2]


def clock(p):
    """The sender's clock in seconds, if this packet carries it."""
    if not (p[3] & 32 and p[4] >= 7 and p[5] & 16): return None
    return (p[6] << 25 | p[7] << 17 | p[8] << 9 | p[9] << 1 | p[10] >> 7) / 90000


def make(whole, holed):
    # Do not change this stream without a red run. FFmpeg 9.1 with the copy in front stopped on it in 8 of 9 runs over SRT, but in
    # none of 3 on one of 640x360 with x264's `ultrafast` and `zerolatency`: with that one this script was green with the fault too.
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "lavfi", "-i", "testsrc2=s=320x180:r=30", "-f", "lavfi", "-i", "sine=r=48000", "-t", str(SECONDS), "-c:v", "libx264",
                    "-bf", "0", "-g", "10", "-pix_fmt", "yuv420p", "-c:a", "aac", "-f", "mpegts", whole], check=True)
    # The tables stay: without them it would be another stream, not a damaged one.
    dice = random.Random(SEED)
    with open(holed, "wb") as f: f.write(b"".join(p for p in packets(whole) if number(p) < 256 or number(p) == 4096 or dice.random() * 100 >= LOSS))


def size(path):
    """The pictures' bytes in the file, by FFmpeg's own count."""
    r = subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-progress", "pipe:1", "-i", path, "-map", "0:V:0", "-c", "copy", "-f", "image2pipe", "/dev/null"], stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, text=True)
    return int(re.findall(r"total_size=(\d+)", r.stdout)[-1])


def even(path):
    """srt-live-transmit keeps a last message that is not full, so empty packets fill it."""
    n = os.path.getsize(path) // PACKET
    with open(path, "ab") as f: f.write((b"\x47\x1f\xff\x10" + b"\xff" * (PACKET - 4)) * (-n % TOGETHER))


def send(show, wire, path, looks):
    """At the stream's own speed, 7 packets to an SRT message, through a pipe that loses none. Every quarter of a second one look at the input."""
    all_, start, first, at, seen = packets(path), time.monotonic(), None, 0.0, 0.0
    for i in range(0, len(all_), TOGETHER):
        group = all_[i:i + TOGETHER]
        for p in group:
            if (t := clock(p)) is not None: first = t if first is None else first; at = t - first
        if (wait := start + at - time.monotonic()) > 0: time.sleep(wait)
        os.write(wire, b"".join(group))
        if time.monotonic() - seen > 0.25: seen = time.monotonic(); looks.append((seen, facts(show)))


def facts(show):
    row = next(r for r in show.look()["srt"]["inputs"] if r["input"] == ss.CALLS)
    return {k: row[k] for k in ("pictures", "retries", "media_bytes", "damaged")}


def round_(show, name, path):
    relay = subprocess.Popen(["srt-live-transmit", "-q", "-chunk:1316", "file://con", "srt://127.0.0.1:%d?mode=listener&transtype=live&passphrase=%s" % (show.call, ss.WORD)],
                             stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    ss.relays.append(relay)
    show.until("the relay", lambda m: ss.listens(show.call))
    # The daemon calls again 0.2 s after a call in vain, and one of those takes 3 s at most. It is there before the first packet.
    show.hold(5); before, looks, begun = facts(show), [], time.monotonic()
    send(show, relay.stdin.fileno(), path, looks); show.hold(2); looks.append((time.monotonic(), facts(show)))
    # The last look came after the sending, so it does not judge the pictures.
    moved = [t for (t, a), (_, b) in zip(looks[1:-1], looks) if a["pictures"] > b["pictures"]]
    # From the first pictures to the end of sending; when, counted from its beginning.
    still, when = max(((b - a, a - begun) for a, b in zip(moved, moved[1:] + [looks[-2][0]])), default=(SECONDS, 0))
    # The sender ends in order, so that nothing is under way: one that is killed takes its last pictures along.
    had = facts(show)["retries"]; relay.stdin.close(); time.sleep(0.5); relay.send_signal(signal.SIGINT)
    show.until("the end of the connection", lambda m: facts(show)["retries"] > had); show.hold(0.5); after = facts(show); relay.kill(); relay.wait()
    got, sent, lost = after["media_bytes"] - before["media_bytes"], size(path), looks[-1][1]["retries"] - before["retries"]
    print("info %s: %d pictures, longest standstill %.1f s (%.1f s after the beginning), %d connections lost, %d of %d bytes, %d packets reported damaged" % (
        name, after["pictures"] - before["pictures"], still, when, lost, got, sent, after["damaged"] - before["damaged"]), flush=True)
    rr.check("%s: the pictures never stand still for %.0f s" % (name, STILL), still < STILL, "%.1f s" % still)
    rr.check("%s: the first connection lasts" % name, lost == 0, "%d lost" % lost)
    return got, sent, after["damaged"] - before["damaged"]


def main():
    signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))
    try:
        print("info %s" % subprocess.run(["ffmpeg", "-version"], stdout=subprocess.PIPE, text=True).stdout.split(" Copyright")[0], flush=True)
        whole, holed = rr.WORK + "/whole.ts", rr.WORK + "/holed.ts"; make(whole, holed); even(whole); even(holed)
        show = ss.Show()
        got, sent, damaged = round_(show, "whole", whole)
        rr.check("whole: the input counted every byte of the pictures and no more", got == sent, "%d of %d" % (got, sent))
        rr.check("whole: no packet is reported damaged", damaged == 0, "%d" % damaged)
        got, sent, damaged = round_(show, "%g %% missing" % LOSS, holed)
        rr.check("%g %% missing: the input counted what arrived" % LOSS, sent * 0.97 <= got <= sent, "%d of %d" % (got, sent))
        rr.check("%g %% missing: the damage arrived" % LOSS, damaged > 0, "%d packets reported damaged" % damaged)
        show.d.stop()
        if rr.BAD: rr.fail("%d of the checks above" % len(rr.BAD))
    except RuntimeError as why:
        print("FAIL %s" % why, flush=True); sys.exit(1)
    finally:
        for x in ss.relays: x.kill(); x.wait()
        for d in rr.p.daemons:
            if d.child.poll() is None: d.child.kill(); d.child.wait()


if __name__ == "__main__": main()
