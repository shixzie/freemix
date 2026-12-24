"""stream_failover.sh WORK MEDIAMTX CERTS. One target with a primary and a backup address, each at its own server,
judged from what both servers recorded. The policy under test:
  a lost server is left for the other address after the reconnect delay, and every further failure changes sides;
  a stream that runs stays where it is, also when the primary comes back;
  the operator's stop and start begins at the primary again."""
import os, secrets, sys, time
sys.dont_write_bytecode = True
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import stream_lab as lab
from stream_show import Show, target

WORK, MTX, CERTS = sys.argv[1:4]
FAILED = []
# Seconds without a picture that a change of server may cost, by what is lost. A killed RTMP server closes its
# connection; an SRT peer is given up after 5 s of silence; a frozen server is noticed when nothing has moved for 10 s.
LIMIT = {"rtmp": 3, "rtmps": 3, "srt": 9, "frozen": 20}


def check(name, good, detail=""):
    print("  %s %s%s" % ("ok  " if good else "FAIL", name, " | " + str(detail)[:700] if detail != "" else ""), flush=True)
    if not good:
        FAILED.append(name)


def word(kind):
    return "%s-%s" % (kind, secrets.token_hex(8))


clip = WORK + "/clip.mp4"
lab.media.make_clip(clip, 7, 7680)


def one(kind, frozen=False):
    name = "frozen " + kind if frozen else kind
    print("== %s" % name)
    key, cam, words = word("key"), word("cam"), word("pass")
    a = lab.MediaMtx(WORK, MTX, [key], [(cam, words)], CERTS + "/good", name=name.replace(" ", "-") + "-a").start()
    b = (lab.MediaMtx(WORK, MTX, [key], [(cam, words)], CERTS + "/good", name=name.replace(" ", "-") + "-b") if kind == "srt" else
         lab.Nginx(WORK, [key], CERTS + "/good", name=name.replace(" ", "-") + "-b")).start()
    at = {"rtmp": lambda r: "rtmp://127.0.0.1:%d/live" % r.rtmp, "rtmps": lambda r: "rtmps://localhost:%d/live" % r.rtmps, "srt": lambda r: "srt://127.0.0.1:%d" % r.srt}[kind]
    show = Show("%s/show-%s" % (WORK, name.replace(" ", "-")), [
        target(1, {"rtmp": "Rtmp", "rtmps": "Rtmps", "srt": "Srt"}[kind], at(a), "publish:" + cam if kind == "srt" else key, backup=at(b), passphrase=words if kind == "srt" else None)],
        clip, [key, cam, words], ["--tls-ca-file", CERTS + "/ca.pem"])
    most = LIMIT["frozen" if frozen else kind]

    def moves(to_backup, seconds):
        begin = time.time()
        ok = lab.wait(seconds, lambda: (lambda d: d["state"] == "live" and d["backup"] == to_backup)(show.state(1)))
        return ok, time.time() - begin

    show.start(1)
    check("%s: starts at the primary" % name, show.live(1) and not show.state(1)["backup"])
    time.sleep(6)
    a.freeze() if frozen else a.kill()
    ok, took = moves(True, most + 10)
    check("%s: the backup takes over" % name, ok, "live there after %.1f s, %d reconnects" % (took, show.state(1)["reconnects"]))
    time.sleep(3)
    if frozen:
        a.kill()
    a.start()
    time.sleep(8)
    d = show.state(1)
    check("%s: the primary is back, and the stream stays at the backup" % name, d["state"] == "live" and d["backup"], "%d reconnects" % d["reconnects"])
    b.kill()
    ok, took = moves(False, most + 10)
    check("%s: the backup dies, and the primary has it again" % name, ok, "live there after %.1f s" % took)
    b.start()
    time.sleep(6)
    # From the backup, a deliberate stop and start goes to the primary.
    a.kill()
    ok, _ = moves(True, LIMIT[kind] + 10)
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
        check("%s: at most %d s are missing between the two servers" % (name, most), 0 <= there <= most and 0 <= back <= LIMIT[kind], "%.2f s when the primary went, %.2f s when the backup went" % (there, back))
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
    # 200 + 400 + 800 + 1600 + 3200 ms, and the time of six tries.
    check("no server: five more tries in turn, 6.2 s of pauses, then failed", d["state"] == "failed" and d["reconnects"] == 5 and 6.2 <= took <= 12 and
          all(b == (n % 2 == 1) for _, n, b in sides), "%s, %s after %.1f s: %s" % (d["state"], d["fault"], took, sides))
    show.end()


try:
    for part in (sys.argv[4:] or ["rtmp", "rtmps", "srt", "frozen", "gone"]):
        gone() if part == "gone" else one("rtmp", True) if part == "frozen" else one(part)
finally:
    lab.end_all()
if FAILED:
    print("FAILED: " + "; ".join(FAILED)[:2000])
sys.exit(1 if FAILED else 0)
