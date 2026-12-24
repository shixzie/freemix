"""The measurement of schedule_late.sh.

Each run sets a start for a whole second, kills the daemon and starts another that is up more than a second after that
time, so it joins the list where it should be by then. The recording says when each picture was on air. Three numbers
tell where a delay comes from: what the daemon's own answers say, the first picture, and the last picture of the item."""
import os, statistics, sys, time

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_restart import FPS, Daemon, check, note, place, read_recording, start_word

RUNS = int(sys.argv[1])


def centile(values, part):
    values = sorted(values)
    return values[min(len(values) - 1, int(part * len(values)))]


entries = show.build_show()
d = Daemon()
r = d.cli("playlist", "set", "off", *[e.word() for e in entries])
check("the daemon takes the list", r.returncode == 0, (r.stdout + r.stderr).strip()[:300])
rows, odd, still = [], [], []
for run in range(RUNS):
    entry = 1 + run * 7 % 180
    at = int(time.time()) + 2
    r = d.cli("playlist", "times", "set", start_word(run + 1, at, "UTC", "entry=%d" % entry))
    if r.returncode:
        check("run %d: the start is taken" % (run + 1), False, r.stderr.strip()[:200])
        break
    d.kill()
    # More than a second late however fast it starts: anything less is on time and joins nothing.
    time.sleep(max(0.0, at + 0.9 + run % 13 * 0.1 - time.time()))
    d = Daemon()
    d.watch(d.ready + 4.5)
    d.at, d.entry = at, entry
    if run == RUNS - 1:
        d.p.terminate()
        d.p.wait(20)
for d in show.DAEMONS[1:]:
    if d.p.poll() is None:
        d.kill()
    read_recording(d, entries)
    if d.origin is None or not d.items:
        odd.append("daemon %d: the recording cannot be placed" % d.number)
        continue
    first = next((s for s in d.seen if s["state"] == "Playing"), None)
    if not first:
        odd.append("daemon %d: nothing played" % d.number)
        continue
    # By its answers: when the joined item began, against when it was due. Before the join it still names the old one.
    first = next((s for s in d.seen if s["state"] == "Playing" and s["playlist"].get("joined_frames")), None)
    clock = []
    for s in d.seen:
        if first and s["state"] == "Playing" and s["entry"] == first["entry"] and s["playlist"].get("joined_frames"):
            due = d.at + sum(e.seconds for e in entries[d.entry - 1:s["entry"] - 1])
            clock.append(s["wall"] - s["offset"] / FPS - due)
    # An item that was over before its reader had opened shows one picture and no movement: then the next one is judged.
    i = next((x for x in d.items if x.last > x.first), d.items[0])
    if i is not d.items[0]:
        still.append(sum(x.reached - x.begin for x in d.items[:d.items.index(i)]))
    wall = d.origin + i.begin
    if wall - d.at <= 1:
        odd.append("daemon %d: it was not late" % d.number)
        continue
    number, gone = place(entries, d.entry, wall - d.at)
    near = [n for n in (number, number - 1, number + 1) if n >= d.entry and not entries[n - 1].card and entries[n - 1].clip.number == i.clip]
    if not near:
        odd.append("daemon %d: clip %d is on air and not entry %d" % (d.number, i.clip, number))
        continue
    e = entries[near[0] - 1]
    due = d.at + sum(x.seconds for x in entries[d.entry - 1:near[0] - 1])
    rate = float(e.clip.rate)
    begin = wall - i.first / rate - due
    end = d.origin + i.reached - i.last / rate - due
    rows.append((end, begin, statistics.median(clock) if clock else None, i.reached - i.begin, rate, wall - d.ready))
    note("daemon %2d: %.2f s late, entry %3d at %5.2f frames/s: behind %+.3f s at its first picture, %+.3f s at its last, %.2f s later; by its answers %s" % (
        d.number, wall - d.at, near[0], rate, begin, end, i.reached - i.begin, "%+.3f s" % statistics.median(clock) if clock else "not known"))
check("every run joined late and could be judged", len(rows) >= RUNS - 2, "%d of %d; %s" % (len(rows), RUNS, odd[:4]))
for name, k in (("at the first picture", 1), ("at the end of the item", 0), ("by the daemon's answers", 2)):
    v = [r[k] for r in rows if r[k] is not None]
    note("%-24s %2d runs: p50 %+.3f s, p95 %+.3f s, worst %+.3f s, least %+.3f s" % (name, len(v), centile(v, 0.5), centile(v, 0.95), max(v, key=abs), min(v)))
v = [r[0] - r[2] for r in rows if r[2] is not None]
note("  of that, what the daemon's own count does not say: p50 %+.3f s, worst %+.3f s" % (centile(v, 0.5), max(v, key=abs)))
for what, k in (("clip rate", 4),):
    for value in sorted({r[k] for r in rows}):
        v = [r[0] for r in rows if r[k] == value]
        note("  %s %.2f: %d runs, median %+.3f s, worst %+.3f s" % (what, value, len(v), statistics.median(v), max(v, key=abs)))
note("  %d runs began with an item that was over before its reader had opened; it stood still for %.2f s at most, and the next item is judged" % (len(still), max(still, default=0)))
long = [r[0] for r in rows if r[3] >= 0.5]
note("  %d items that stayed on air for 0.5 s or more: worst %+.3f s" % (len(long), max(long, key=abs, default=0)))
check("no item joined late ends more than %.2f s from its time" % show.LATE_LIMIT, all(abs(r[0]) <= show.LATE_LIMIT for r in rows), max((abs(r[0]) for r in rows), default=None))
for d in show.DAEMONS:
    if d.p.poll() is None:
        d.p.kill()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS schedule_late")
sys.exit(bool(show.FAILED))
