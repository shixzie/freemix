"""The cases of omt_rates.sh."""
import os, socket, sys, time

sys.path.insert(0, "tools/e2e")
from omt_show import *


def chain(name, w, h, num, den, seconds, play=(), watch=(), words=()):
    """Reference sender -> daemon's Program -> reference receiver. Gives (sender, receiver, daemon's input row, CPU share)."""
    path = bundle("%s%d" % (name, Daemon.count), w, h, num, den, {3: network()}, program=3, preview=2)
    source = Peer("play", "Rates", "seconds=%d" % (seconds + 60), "w=%d" % w, "h=%d" % h, "rate=%d/%d" % (num, den), "flash=2", *play)
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % source.port(), "--omt-output", "program=127.0.0.1:6500", *words)
    until(lambda: d.input(3).get("pictures", 0) > 60)
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=%d" % seconds, *watch)
    until(lambda: watcher.last("first"))
    cpu, begin = d.usage()[0], time.time()
    before = d.input(3)
    time.sleep(seconds - 4)
    share = (d.usage()[0] - cpu) / (time.time() - begin)
    after = d.input(3)
    r = watcher.report()
    d.end(name)
    source.stop()
    after["dropped"] -= before.get("dropped", 0)
    return source, r, after, share


def steady(name, r, shape, row, share, seconds, num, den, flags="None"):
    due = (seconds - 1) * num / den
    lost = number(r, "missed") + number(r, "repeats")
    good = r.get("shape") == shape and r.get("flags") == flags and number(r, "pictures") > due * 0.97 and lost <= due * 0.01 and row["corrupt"] == 0
    check(name, good, "%s | daemon input %s | %.2f cores" % (brief(r), {k: row[k] for k in ("pictures", "dropped", "corrupt")}, share))
    sync = triple(r, "sync")
    check(name + ": picture and sound stay together", abs(sync[1]) <= 40, "ms late " + r.get("sync", ""))


def case_rates():
    for w, h, num, den in [(1920, 1080, 60000, 1001), (1920, 1080, 60, 1), (1280, 720, 120, 1)]:
        _, r, row, share = chain("rates", w, h, num, den, 16)
        steady("%dx%d at %d/%d both ways" % (w, h, num, den), r, "%dx%d@%d/%d" % (w, h, num, den), row, share, 16, num, den)


def case_fields():
    """Interlaced frames in. Program itself is progressive."""
    _, r, row, share = chain("fields", 1920, 1080, 30, 1, 12, play=["kind=uyvy-i"])
    steady("1080i in at 30 frames a second", r, "1920x1080@30/1", row, share, 12, 30, 1)


def case_slow():
    """A receiver whose link is too slow gets the newest, not a growing queue."""
    path = bundle("slow%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=3, preview=2)
    source = Peer("play", "Slow", "seconds=150", "detail=1")
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % source.port(), "--omt-output", "program=127.0.0.1:6500")
    until(lambda: d.input(3).get("pictures", 0) > 60)
    sizes = {}
    for quality in ("Low", "Medium", "High"):
        r = Peer("watch", "omt://127.0.0.1:6500", "seconds=8", "quality=" + quality).report()
        sizes[quality] = number(r, "bytes") / max(1, number(r, "frames"))
        check("quality %s arrives whole" % quality, number(r, "missed") <= 1 and number(r, "pictures") > 200, "%.0f bytes a frame, library dropped %s" % (sizes[quality], r.get("dropped")))
    check("a higher quality is larger", sizes["Low"] < sizes["Medium"] < sizes["High"], sizes)
    need = sizes["Medium"] * 8 * 30 / 1000
    for part in (0.5, 0.2):
        link = Process("link%d" % (part * 10), ["python3", "-P", "tools/e2e/omt_link.py", "6600", "6500", "%d" % (need * part)])
        until(lambda: link.last("ready"))
        before = d.output("program").get("dropped", 0)
        slow = Peer("watch", "omt://127.0.0.1:6600", "seconds=30", "quality=Medium")
        quick = Peer("watch", "omt://127.0.0.1:6500", "seconds=20", "quality=Medium")
        f, r = quick.report(), slow.report()
        dropped = d.output("program").get("dropped", 0) - before
        ages, got = triple(r, "age"), number(r, "pictures")
        name = "a link with %d%% of the speed" % (part * 100)
        check(name + " still gets whole, newest pictures", got > 30 * 30 * part * 0.5 and number(r, "backwards") == 0 and number(r, "worst") < 12, brief(r))
        check(name + " does not fall behind", ages[1] < 1000, "age ms median/99%%/most %s" % r.get("age"))
        check(name + " is counted", dropped > 0 and abs(number(r, "missed") - dropped) < 60, "daemon dropped %d, receiver missed %s of %s" % (dropped, r.get("missed"), number(r, "missed") + got))
        check(name + " leaves others alone", number(f, "missed") <= 1 and triple(f, "age")[1] < 250, brief(f))
        link.stop()
    d.end("slow")
    source.stop()


def case_storm():
    """Connections that come and go by the hundred leave nothing behind."""
    path = bundle("storm%d" % Daemon.count, 1280, 720, 30, 1, {3: network()}, program=3, preview=2)
    source = Peer("play", "Storm", "seconds=150")
    link = Process("storm", ["python3", "-P", "tools/e2e/omt_link.py", "6600", str(source.port()), "1000000", "700"])
    until(lambda: link.last("ready"))
    d = Daemon(path, "--omt-input", "3=127.0.0.1:6600", "--omt-output", "program=127.0.0.1:6500")
    until(lambda: d.input(3).get("generation", 0) > 2)
    first = d.usage()
    hello = b"<OMTSubscribe Video=\"true\" />"
    frame = bytes([1, 1]) + bytes(8) + bytes(2) + len(hello).to_bytes(4, "little") + hello
    for turn in range(400):
        with socket.create_connection(("127.0.0.1", 6500)) as s:
            if turn % 4:
                s.sendall(frame if turn % 4 < 3 else b"\xff" * 64)
            if turn % 8 == 1:
                s.settimeout(0.2)
                try:
                    s.recv(100000)
                except OSError:
                    pass
        time.sleep(0.05)
    until(lambda: d.output("program").get("receivers") == 0)
    last = d.usage()
    check("the source came back every time", d.input(3).get("generation", 0) > 15, "generation %s" % d.input(3).get("generation"))
    check("no thread or file stays behind", last[2] <= first[2] and last[3] <= first[3] + 2, "threads %d then %d, files %d then %d" % (first[2], last[2], first[3], last[3]))
    check("memory stays", last[1] < first[1] + 60, "MiB %.0f then %.0f" % (first[1], last[1]))
    r = Peer("watch", "omt://127.0.0.1:6500", "seconds=5").report()
    check("a receiver is still served", number(r, "pictures") > 100, brief(r))
    d.end("storm")
    link.stop()
    source.stop()


def case_soak():
    """1080p60 VMX in and out at once; OMT_SOAK_RATE for another rate."""
    rate = int(os.environ.get("OMT_SOAK_RATE", "60"))
    seconds = int(os.environ.get("OMT_SOAK", "600"))
    path = bundle("soak", 1920, 1080, rate, 1, {3: network()}, program=3, preview=2)
    source = Peer("play", "Soak", "seconds=%d" % (seconds + 30), "w=1920", "h=1080", "rate=%d/1" % rate, "flash=5", "detail=1")
    d = Daemon(path, "--omt-input", "3=127.0.0.1:%d" % source.port(), "--omt-output", "program=127.0.0.1:6500")
    until(lambda: d.input(3).get("pictures", 0) > 120)
    watcher = Peer("watch", "omt://127.0.0.1:6500", "seconds=%d" % seconds)
    until(lambda: watcher.last("first"))
    begin, cpu, before = time.time(), d.usage()[0], d.input(3)
    rows, busy = [], {}
    while time.time() < begin + seconds - 5:
        time.sleep(1)
        media = d.media().get("omt") or {}
        for way in ("inputs", "outputs"):
            key = "%s %s" % (way, media.get(way, [{}])[0].get("waiting"))
            busy[key] = busy.get(key, 0) + 1
        if len(rows) < (time.time() - begin) / 30:
            use = d.usage()
            rows.append((time.time() - begin, use[1], use[2], use[3], (use[0] - cpu) / (time.time() - begin)))
            print("  at %4.0f s: %6.1f MiB, %d threads, %d files, %.2f cores" % rows[-1], flush=True)
    row, out = d.input(3), d.output("program")
    r = watcher.report()
    d.end("soak")
    source.p.terminate()
    due = seconds * rate
    print("  seconds with each number of pictures waiting:", dict(sorted(busy.items(), key=str)))
    print("  daemon input", row, "| output", out)
    lost = number(r, "missed") + number(r, "repeats")
    check("the soak loses next to nothing", number(r, "pictures") > due * 0.99 and lost < due * 0.002, brief(r))
    check("nothing was damaged", row["corrupt"] == 0 and row["generation"] == before["generation"], "dropped on the way in %d" % (row["dropped"] - before["dropped"]))
    check("the age does not grow", number(r, "final") < number(r, "first") + 40, "median ms in the first minute %s, in the last %s" % (r.get("first"), r.get("final")))
    check("picture and sound stay together", abs(triple(r, "sync")[1]) <= 40, "ms late " + r.get("sync", ""))
    calm = [x for x in rows if x[0] > min(60, seconds / 4)]
    check("memory is flat", calm[-1][1] < calm[0][1] + 16, "MiB %.1f after a minute, %.1f at the end" % (calm[0][1], calm[-1][1]))
    check("threads and files are flat", calm[-1][2] <= calm[0][2] and calm[-1][3] <= calm[0][3])


CASES = {"rates": case_rates, "fields": case_fields, "slow": case_slow, "storm": case_storm, "soak": case_soak}
for case in sys.argv[1:] or ["rates", "fields", "slow", "storm"]:
    CASES[case]()
finish()
