"""stream_failover.sh WORK MEDIAMTX CERTS. One target with a primary and a backup address, each at its own server,
judged from what both servers recorded. The policy under test:
  a lost server is left for the other address after the reconnect delay, and every further failure changes sides;
  a stream that runs stays where it is, also when the primary comes back;
  the operator's stop and start begins at the primary again."""
import os, secrets, subprocess, sys, time
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import stream_lab as lab
from stream_show import Show, target

WORK, MTX, CERTS = sys.argv[1:4]
FAILED = []
# Seconds without a picture that a change of server may cost, by what is lost and over which protocol.
# killed: RTMP hears of the closed connection at once. SRT closes nothing: a dead server is silent like an interruption, and one
# of 0.3 s must be survived. It is noticed after 1 s, and the next server has it 0.9 s later: 1.7 to 2.1 s as measured. An output
# without a backup waits longer (pkgs/live_sink/srt_sending.blood); every case here has one.
# frozen, cut: nothing closes. RTMP's buffers, ours and a frozen server's own, fill for 4 to 6 s at 2.7 Mbit/s, and
# 6 s without movement then end the stream. SRT as above.
LIMIT = {"killed": {"rtmp": 2, "rtmps": 2, "srt": 2.5}, "frozen": {"rtmp": 14, "rtmps": 14, "srt": 2.5}, "cut": {"rtmp": 12, "rtmps": 12, "srt": 2.5}}


def check(name, good, detail=""):
    print("  %s %s%s" % ("ok  " if good else "FAIL", name, " | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def word(kind):
    return "%s-%s" % (kind, secrets.token_hex(8))


clip = WORK + "/clip.mp4"
lab.media.make_clip(clip, 7, 7680)


def drop(port, udp):
    """The network path is gone: packets both ways vanish, and no socket hears of it."""
    for way in ("--dport", "--sport"):
        subprocess.run(["iptables", "-I", "INPUT", "-i", "lo", "-p", "udp" if udp else "tcp", way, str(port), "-j", "DROP"], check=True)


def one(kind, how="killed"):
    name = "%s %s" % (how, kind)
    print("== %s" % name)
    key, cam, words = word("key"), word("cam"), word("pass")
    a = lab.MediaMtx(WORK, MTX, [key], [(cam, words)], CERTS + "/good", name=name.replace(" ", "-") + "-a").start()
    b = (lab.MediaMtx(WORK, MTX, [key], [(cam, words)], CERTS + "/good", name=name.replace(" ", "-") + "-b") if kind == "srt" else
         lab.Nginx(WORK, [key], CERTS + "/good", name=name.replace(" ", "-") + "-b")).start()
    at = {"rtmp": lambda r: "rtmp://127.0.0.1:%d/live" % r.rtmp, "rtmps": lambda r: "rtmps://localhost:%d/live" % r.rtmps, "srt": lambda r: "srt://127.0.0.1:%d" % r.srt}[kind]
    show = Show("%s/show-%s" % (WORK, name.replace(" ", "-")), [
        target(1, {"rtmp": "Rtmp", "rtmps": "Rtmps", "srt": "Srt"}[kind], at(a), "publish:" + cam if kind == "srt" else key, backup=at(b), passphrase=words if kind == "srt" else None)],
        clip, [key, cam, words], ["--tls-ca-file", CERTS + "/ca.pem"])
    most, closed = LIMIT[how][kind], LIMIT["killed"][kind]

    def moves(to_backup, seconds):
        begin = time.time()
        ok = lab.wait(seconds, lambda: (lambda d: d["state"] == "live" and d["backup"] == to_backup)(show.state(1)))
        return ok, time.time() - begin

    show.start(1)
    check("%s: starts at the primary" % name, show.live(1) and not show.state(1)["backup"])
    time.sleep(6)
    if how == "cut":
        drop(getattr(a, kind), kind == "srt")
    elif how == "frozen":
        a.freeze()
    else:
        a.kill()
    faults, begin, noticed = set(), time.time(), None
    while noticed is None and time.time() - begin < most + 10:
        d = show.state(1)
        if d["reconnects"]:
            noticed = time.time() - begin
        elif d["fault"]:
            faults.add(d["fault"])
        time.sleep(0.02)
    ok, took = moves(True, 20)
    check("%s: noticed" % name, noticed is not None and noticed <= most, "after %.2f s" % noticed if noticed else "never")
    check("%s: the backup takes over" % name, ok, "%d reconnects" % show.state(1)["reconnects"])
    time.sleep(3)
    if how != "killed":
        a.kill()
    if how == "cut":
        subprocess.run(["iptables", "-F", "INPUT"], check=True)
    a.start()
    time.sleep(8)
    d = show.state(1)
    check("%s: the primary is back, and the stream stays at the backup" % name, d["state"] == "live" and d["backup"], "%d reconnects" % d["reconnects"])
    b.kill()
    ok, took = moves(False, closed + 10)
    check("%s: the backup dies, and the primary has it again" % name, ok, "live there after %.1f s" % took)
    b.start()
    time.sleep(6)
    # From the backup, a deliberate stop and start goes to the primary.
    a.kill()
    ok, _ = moves(True, closed + 10)
    a.start()
    show.stop(1)
    show.off(1)
    time.sleep(1)
    show.start(1)
    check("%s: after a stop and a start the primary is first" % name, ok and show.live(1) and not show.state(1)["backup"])
    time.sleep(4)
    show.stop(1)
    check("%s: stops" % name, show.off(1))
    code = show.end()
    a.end()
    b.end()
    check("%s: the daemon ends by itself" % name, code == 0, code)
    # a: until it died, after the backup died, after the restart. b: the whole time between, and shortly at the end.
    program = show.program()
    at_a, at_b = [lab.Take(f).beside(program) for f in a.takes()], [lab.Take(f).beside(program) for f in b.takes()]
    for t, who in [(t, "primary") for t in at_a] + [(t, "backup") for t in at_b]:
        print("       %s: pictures %d to %d: %s" % (who, t.first, t.last, t.says()))
    check("%s: every recording is whole and in sync" % name, len(at_a) == 3 and len(at_b) >= 1 and all(t.missing == t.repeated == t.back == t.unread == 0 and t.in_sync() for t in at_a + at_b[:1]),
          "%d at the primary, %d at the backup" % (len(at_a), len(at_b)))
    if len(at_a) == 3 and at_b:
        there, back = lab.lost_between(at_a[0], at_b[0]) / 30, lab.lost_between(at_b[0], at_a[1]) / 30
        check("%s: at most %g s are missing between the two servers" % (name, most), 0 <= there <= most and 0 <= back <= closed, "%.2f s when the primary went, %.2f s when the backup went" % (there, back))
        check("%s: the backup recorded on after the primary was back" % name, at_b[0].count >= 30 * 10)
    leaks = show.leaks()
    check("%s: no key or passphrase in arguments, environment, log, status or journal" % name, not leaks, leaks)


def gone():
    """Neither address answers: both are tried in turn, with growing pauses, and then it says so."""
    print("== no server at all")
    key = word("key")
    p, q = lab.ports(2)
    show = Show(WORK + "/show-gone", [target(1, "Rtmp", "rtmp://127.0.0.1:%d/live" % p, key, backup="rtmp://127.0.0.1:%d/live" % q, attempts=5, delay=200)], clip, [key])
    begin, sides = time.time(), []
    show.start(1)
    while time.time() - begin < 40:
        d = show.state(1)
        if not sides or sides[-1][1] != d["reconnects"]:
            sides.append((round(time.time() - begin, 1), d["reconnects"], d["backup"]))
        if d["state"] == "failed":
            break
        time.sleep(0.05)
    took = time.time() - begin
    # The first change does not wait. Then 200 + 400 + 800 + 1600 ms, and the time of six tries.
    check("no server: five more tries in turn, 3 s of pauses, then failed", d["state"] == "failed" and d["reconnects"] == 5 and 3.0 <= took <= 9 and
          all(b == (n % 2 == 1) for _, n, b in sides), "%s, %s after %.1f s: %s" % (d["state"], d["fault"], took, sides))
    show.end()


try:
    for part in (sys.argv[4:] or ["%s-%s" % (h, k) for h in LIMIT for k in LIMIT[h]] + ["gone"]):
        gone() if part == "gone" else one(*reversed(part.split("-")))
finally:
    lab.end_all()
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:2000])
sys.exit(1 if FAILED else 0)
