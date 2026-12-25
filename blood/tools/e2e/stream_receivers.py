"""stream_receivers.sh WORK MEDIAMTX CERTS. Program goes to eight independent receivers, five and then three at once, then to bad ones."""
import os, secrets, subprocess, sys, time
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import stream_lab as lab
from stream_show import Show, target

WORK, MTX, CERTS = sys.argv[1:4]
SECONDS = int(os.environ.get("STREAM_SECONDS", "40"))
FAILED = []


def check(name, good, detail=""):
    print("  %s %s%s" % ("ok  " if good else "FAIL", name, " | " + str(detail)[:600] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def word(kind):
    return "%s-%s" % (kind, secrets.token_hex(8))


clip = WORK + "/clip.mp4"
lab.media.make_clip(clip, 7, 7680)
CA = ["--tls-ca-file", CERTS + "/ca.pem"]


def healthy():
    print("== eight receivers, five and then three at once, %d s each" % SECONDS)
    keys = {n: word("key") for n in (1, 2, 3, 4, 7)}
    ids, words = {5: "publish:" + word("cam")}, {n: word("pass") for n in (5, 6, 8)}
    mtx = lab.MediaMtx(WORK, MTX, [keys[1], keys[2]], [(ids[5][8:], words[5])], CERTS + "/good").start()
    nginx = lab.Nginx(WORK, [keys[3], keys[4]], CERTS + "/good").start()
    live, listen, caught = lab.SrtTransmit(WORK, words[6]).start(), lab.FfmpegListener(WORK, key=keys[7]).start(), lab.FfmpegListener(WORK, word=words[8]).start()
    time.sleep(1)
    srt = "srt://127.0.0.1:%d"
    names = {1: "MediaMTX over RTMP", 2: "MediaMTX over RTMPS", 3: "nginx over RTMP", 4: "nginx over RTMPS", 5: "MediaMTX over SRT",
             6: "srt-live-transmit over SRT", 7: "FFmpeg over RTMP", 8: "FFmpeg over SRT"}
    targets = [
        target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % mtx.rtmp, keys[1]), target(2, "Rtmps", "rtmps://localhost:%d/live" % mtx.rtmps, keys[2]),
        target(3, "Rtmp", "rtmp://127.0.0.1:%d/live" % nginx.rtmp, keys[3]), target(4, "Rtmps", "rtmps://localhost:%d/live/" % nginx.rtmps, keys[4]),
        target(5, "Srt", srt % mtx.srt, ids[5], passphrase=words[5]), target(6, "Srt", srt % live.srt, word("unused"), passphrase=words[6]),
        target(7, "Rtmp", "rtmp://127.0.0.1:%d/live" % listen.rtmp, keys[7]), target(8, "Srt", srt % caught.srt, word("unused"), passphrase=words[8]),
    ]
    all_words, found = [*keys.values(), *words.values(), ids[5]], {}
    for part in ((1, 2, 3, 4, 5), (6, 7, 8)):
        show = Show("%s/healthy%d" % (WORK, part[0]), [t for t in targets if t["id"] in part], clip, all_words, CA)
        show.start(*part)
        for n in part:
            check("%s: live" % names[n], show.live(n), show.state(n)["fault"] or "")
        time.sleep(SECONDS)
        ends = {n: show.state(n) for n in part}
        show.stop(*part)
        check("all stop", show.off(*part))
        code = show.end()
        program = show.program()
        for r in ((mtx, nginx) if 1 in part else (live, listen, caught)):
            r.end()
        if 1 in part:
            for n, server, path in ((1, mtx, keys[1]), (2, mtx, keys[2]), (3, nginx, keys[3]), (4, nginx, keys[4]), (5, mtx, ids[5][8:])):
                found[n] = [f for f in server.takes() if path in f]
        else:
            found.update({6: live.takes(), 7: listen.takes(), 8: caught.takes()})
        for n in part:
            d = ends[n]
            if len(found[n]) != 1:
                check("%s: one recording" % names[n], False, found[n])
                continue
            take = lab.Take(found[n][0]).beside(program)
            check("%s: every picture, none twice, none lost" % names[n], take.whole() and take.count >= SECONDS * 30, take.says())
            check("%s: sound with its picture" % names[n], take.in_sync() and len(take.sync) >= SECONDS - 3)
            check("%s: its health was clean" % names[n], d["state"] == "live" and d["fault"] is None and d["reconnects"] == 0 and d["dropped"] == 0, "%s, %s" % (d["state"], d["fault"]))
        check("the daemon ends by itself", code == 0, code)
        leaks = show.leaks()
        check("no key or passphrase in arguments, environment, log, status or journal", not leaks and len(show.watch.seen) >= len(part), leaks or "%d FFmpegs looked at" % len(show.watch.seen))


def still():
    """A holding slide compresses to almost nothing. Receivers want the rate they were told all the same."""
    print("== a picture that never changes")
    slide, key, words, seconds = WORK + "/slide.mp4", word("key"), word("pass"), [0]
    subprocess.run(["ffmpeg", "-v", "error", "-f", "lavfi", "-i", "color=c=0x305080:s=1280x720:r=30", "-f", "lavfi", "-i", "anullsrc=r=48000:cl=stereo",
                    "-t", "10", "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac", slide], check=True)
    nginx = lab.Nginx(WORK, [key], name="nginx-still").start()
    caught = lab.SrtTransmit(WORK, words, name="transmit-still").start()
    show = Show(WORK + "/still", [target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % nginx.rtmp, key),
                                  target(2, "Srt", "srt://127.0.0.1:%d" % caught.srt, word("unused"), passphrase=words)], slide, [key, words])
    show.start(1, 2)
    check("the slide is live", show.live(1) and show.live(2))
    time.sleep(5)
    # What has arrived over SRT, looked at once a second for a minute.
    sizes, begin = [], time.time()
    for n in range(61):
        time.sleep(max(0, begin + n - time.time()))
        sizes.append((time.time(), os.path.getsize(caught.dir + "/1.ts")))
    rates = [(b[1] - a[1]) * 8 / 1000 / (b[0] - a[0]) for a, b in zip(sizes, sizes[1:])]
    mean = sum(rates) / len(rates)
    show.stop(1, 2)
    show.off(1, 2)
    show.end()
    nginx.end()
    caught.end()
    # (2500 + 160) * 1.1 + 100 kbit/s. One picture more or less in a second is 3 %.
    check("SRT arrives at its configured 3026 kbit/s in every second of a minute", 2950 <= mean <= 3080 and min(rates) >= 0.92 * 3026 and max(rates) <= 1.08 * 3026,
          "least %d, mean %d, most %d kbit/s" % (min(rates), mean, max(rates)))
    with open(caught.dir + "/1.ts", "rb") as f:
        ts = f.read()
    empty = sum(1 for i in range(0, len(ts) - 187, 188) if ts[i] == 0x47 and (ts[i + 1] & 31) == 31 and ts[i + 2] == 255)
    check("and the rest of it is null packets", empty * 188 / len(ts) > 0.5, "%d %% of the packets" % (empty * 18800 / len(ts)))
    takes, kbps = nginx.takes(), 0
    if len(takes) == 1:
        packets = subprocess.run(["ffprobe", "-v", "error", "-select_streams", "v", "-show_entries", "packet=size,pts_time", "-of", "csv=p=0", takes[0]], capture_output=True, text=True, check=True).stdout.split()
        at = [(float(t), int(n)) for t, n in (p.split(",")[:2] for p in packets)]
        seconds = [sum(n for t, n in at if s <= t < s + 1) * 8 / 1000 for s in range(5, 60)]
        kbps = sum(seconds) / len(seconds)
    check("2500 kbit/s arrive at the receiver for a still picture", 2350 <= kbps <= 2650 and min(seconds) >= 1250, "%d kbit/s over 55 s, least second %d, most %d" % (kbps, min(seconds), max(seconds)) if takes else "no recording")


def refused():
    """Each fault beside a healthy stream, which must not notice."""
    print("== wrong keys, passphrases, certificates and addresses")
    good, bad, words = word("key"), {n: word("wrong") for n in range(2, 12)}, word("pass")
    mtx = lab.MediaMtx(WORK, MTX, [good], [("cam", words)], CERTS + "/good", name="mediamtx2").start()
    nginx = lab.Nginx(WORK, [good], CERTS + "/good", name="nginx2").start()
    self, wrong, old = (lab.MediaMtx(WORK, MTX, [good, *bad.values()], cert="%s/%s" % (CERTS, c), name="cert-" + c).start() for c in ("self", "wrong", "old"))
    tool = lab.SrtTransmit(WORK, words, name="transmit2").start()
    free, = lab.ports(1)
    srt = "srt://127.0.0.1:%d"
    cases = {
        2: ("a wrong key, MediaMTX", "stream_key_rejected", target(2, "Rtmp", "rtmp://127.0.0.1:%d/live" % mtx.rtmp, bad[2])),
        3: ("a wrong key, nginx", "stream_key_rejected", target(3, "Rtmp", "rtmp://127.0.0.1:%d/live" % nginx.rtmp, bad[3])),
        4: ("a wrong key over TLS, nginx", "stream_key_rejected", target(4, "Rtmps", "rtmps://localhost:%d/live" % nginx.rtmps, bad[4])),
        5: ("a self-signed certificate", "tls_failed", target(5, "Rtmps", "rtmps://localhost:%d/live" % self.rtmps, bad[5])),
        6: ("another host's certificate", "tls_failed", target(6, "Rtmps", "rtmps://localhost:%d/live" % wrong.rtmps, bad[6])),
        7: ("an expired certificate", "tls_failed", target(7, "Rtmps", "rtmps://localhost:%d/live" % old.rtmps, bad[7])),
        8: ("a wrong passphrase, srt-live-transmit", "stream_key_rejected", target(8, "Srt", srt % tool.srt, word("unused"), passphrase=bad[8])),
        9: ("a wrong passphrase, MediaMTX", "stream_key_rejected", target(9, "Srt", srt % mtx.srt, "publish:cam", passphrase=bad[9])),
        10: ("nobody listens, RTMP", "connection_refused", target(10, "Rtmp", "rtmp://127.0.0.1:%d/live" % free, bad[10])),
        11: ("nobody listens, SRT", "connect_timeout", target(11, "Srt", srt % free, bad[11], passphrase=words)),
    }
    for _, _, t in cases.values():
        t["reconnect_attempts"] = 3
    programs = []
    for part in ((2, 3, 4, 8), (5, 6, 7), (9, 10, 11)):
        show = Show("%s/refused%d" % (WORK, part[0]), [target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % mtx.rtmp, good)] + [cases[n][2] for n in part], clip, [good, words, *bad.values()], CA)
        show.start(1)
        check("the healthy one is live", show.live(1))
        show.start(*part)
        # 200, 400 and 800 ms between the tries, and SRT waits 3 s for an answer in each.
        lab.wait(60, lambda: all(show.state(n)["state"] == "failed" for n in part))
        for n in part:
            name, want, _ = cases[n]
            d = show.state(n)
            check("%s: gives up after 3 more tries and says %s" % (name, want), (d["state"], d["fault"], d["reconnects"]) == ("failed", want, 3),
                  "%s, %s, %d reconnects" % (d["state"], d["fault"], d["reconnects"]))
        time.sleep(3)
        d = show.state(1)
        check("the healthy one never noticed", d["state"] == "live" and d["reconnects"] == 0 and d["fault"] is None, "%s, %s" % (d["state"], d["fault"]))
        show.stop(1, *part)
        show.off(1)
        show.end()
        programs.append(show.program())
        leaks = show.leaks()
        check("no key or passphrase in arguments, environment, log, status or journal", not leaks and len(show.watch.seen) >= 4 * len(part), leaks or "%d FFmpegs looked at" % len(show.watch.seen))
    for r in (mtx, nginx, tool, self, wrong, old):
        r.end()
    # One for each of the three shows, in their order.
    takes = [lab.Take(f).beside(p) for f, p in zip(sorted(mtx.takes(), key=os.path.getmtime), programs)]
    check("one recording for each show", len(mtx.takes()) == 3)
    check("and its recordings are whole", len(takes) == 3 and all(t.whole() and t.in_sync() for t in takes), "; ".join(t.says() for t in takes))
    for r, name in ((self, "self-signed"), (wrong, "other host's"), (old, "expired")):
        check("the server with the %s certificate was told no key" % name, "is publishing" not in lab.text(r.log) and not r.takes() and not any(k in lab.text(r.log) for k in bad.values()),
              [l[:200] for l in lab.text(r.log).splitlines() if any(k in l for k in bad.values())][:2])


def killed():
    """The receiver dies in the middle and comes back after 4 s."""
    print("== a receiver killed mid-stream, back after 4 s")
    key, cam, words = word("key"), word("cam"), word("pass")
    mtx = lab.MediaMtx(WORK, MTX, [key], [(cam, words)], name="mediamtx3").start()
    nginx = lab.Nginx(WORK, [key], CERTS + "/good", name="nginx3").start()
    names = {1: ("MediaMTX over RTMP", mtx, key), 2: ("nginx over RTMPS", nginx, key), 3: ("MediaMTX over SRT", mtx, cam)}
    show = Show(WORK + "/killed", [target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % mtx.rtmp, key), target(2, "Rtmps", "rtmps://localhost:%d/live" % nginx.rtmps, key),
                                   target(3, "Srt", "srt://127.0.0.1:%d" % mtx.srt, "publish:" + cam, passphrase=words)], clip, [key, cam, words], CA)
    show.start(*names)
    for n in names:
        check("%s: live" % names[n][0], show.live(n))
    time.sleep(8)
    mtx.kill()
    nginx.kill()
    down, seen, back = time.time(), {}, {}
    while time.time() - down < 40 and len(back) < 3:
        if mtx.p.poll() is not None and time.time() - down >= 4:
            mtx.start()
            nginx.start()
        for n in names:
            d = show.state(n)
            if n not in seen and d["reconnects"]:
                seen[n] = (time.time() - down, d["fault"])
            if n in seen and n not in back and d["state"] == "live":
                back[n] = (time.time() - down, d["reconnects"])
        time.sleep(0.05)
    time.sleep(8)
    ends = {n: show.state(n) for n in names}
    show.stop(*names)
    show.off(*names)
    show.end()
    program = show.program()
    mtx.end()
    nginx.end()
    for n, (name, server, path) in names.items():
        takes = [lab.Take(f).beside(program) for f in server.takes() if path in f]
        ok = len(takes) == 2 and n in back
        lost = lab.lost_between(*takes) if len(takes) == 2 else None
        # RTMP hears of it at once. SRT notices after 1 s. Then up to 3.2 s between tries, and the encoder's start.
        most = 30 * 9
        check("%s: comes back by itself, and only the time between is lost" % name, ok and lost <= most and all(t.missing == t.repeated == t.back == 0 and t.in_sync() for t in takes),
              "noticed after %.1f s as %s, live after %.1f s and %d tries, %s pictures (%.1f s) lost; %s" % (*seen.get(n, (0, "nothing")), *back.get(n, (0, 0)), lost, (lost or 0) / 30, " / ".join(t.says() for t in takes)))
        check("%s: the loss was named connection_lost or the server's absence" % name, seen.get(n, (0, ""))[1] == "connection_lost" and ends[n]["fault"] is None, seen.get(n))
    leaks = show.leaks()
    check("no key or passphrase anywhere", not leaks, leaks)


try:
    for part in (sys.argv[4:] or ["healthy", "still", "refused", "killed"]):
        globals()[part]()
finally:
    lab.end_all()
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:2000])
sys.exit(1 if FAILED else 0)
