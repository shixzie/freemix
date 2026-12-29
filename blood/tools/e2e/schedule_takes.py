"""The cases of schedule_takes.sh. Every picture of a clip says which one it is, so the recording shows whether an
old picture was on air between a take and the first frame of its movie."""
import os, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import read_pictures
from schedule_restart import FPS, Daemon, check, finish, note


def runs(pictures):
    """[clip, first frame, last frame, pictures at the first frame, pictures at the last frame, begin], in the order on air."""
    out = []
    for n, p in enumerate(pictures):
        if p is None:
            continue
        clip, frame = p
        if out and out[-1][0] == clip and frame >= out[-1][2] and n - out[-1][6] < 10:
            row = out[-1]
            if frame == row[1]:
                row[3] += 1
            row[4] = row[4] + 1 if frame == row[2] else 1
            row[2], row[6] = frame, n
        else:
            out.append([clip, frame, frame, 1, 1, n, n])
    return out


def main():
    entries = [e for e in show.build_show() if not e.card and not e.fade][:6]
    a, b = entries[0].clip, entries[1].clip
    d = Daemon()
    word = lambda n, clip: "%d:%d:60:cut:media" % (n, 100 + clip.number)
    r = d.cli("playlist", "set", "off", *[word(n + 1, a if n < 5 else b) for n in range(8)])
    check("one movie five times, then another three times", r.returncode == 0, r.stderr.strip()[:300])
    # Every movie has played to its end once by now, so each stands on its last picture.
    time.sleep(4)
    for turn in range(2):
        check("start %d from stopped" % (turn + 1), d.cli("playlist", "start").returncode == 0)
        until = time.time() + 5 * a.seconds + 3 * b.seconds + 7
        while d.state()["state"] != "Finished" and time.time() < until:
            time.sleep(0.1)
        check("it runs to its end", d.seen[-1]["state"] == "Finished", d.seen[-1]["state"])
        time.sleep(3)
    r = d.cli("playlist", "set", "one", word(1, b))
    check("one entry that repeats", r.returncode == 0, r.stderr.strip()[:300])
    time.sleep(1)
    d.cli("playlist", "start")
    time.sleep(3 * b.seconds + 1)
    d.p.terminate()
    d.p.wait(20)
    found = runs(read_pictures(whole_film(d.record)))
    for clip, first, last, at_first, at_last, begin, end in found:
        note("%6.2f s: clip %02d frames %d to %d; the first stands for %d pictures, the last for %d" % (begin / FPS, clip, first, last, at_first, at_last))
    flash = [r for r in found if r[1] == r[2]]
    check("no take shows an old picture of its movie", not flash, flash)
    check("every take begins at the first frame", all(r[1] <= 2 for r in found), [r[1] for r in found])
    want = 2 * (5 * [a] + 3 * [b]) + 3 * [b]
    check("every airing is there, in order", [r[0] for r in found[:len(want)]] == [c.number for c in want], [r[0] for r in found])
    rate = lambda c: -(-FPS * c.rate.denominator // c.rate.numerator)
    clips = {a.number: a, b.number: b}
    stands = [r[4] - rate(clips[r[0]]) for i, r in enumerate(found) if i not in (7, 15) and i < len(found) - 1]
    note("extra pictures of a last frame before the next take: %s" % stands)
    check("the last frame stands for no more than two pictures too many before a repeat", max(stands, default=9) <= 2, stands)
    finish_as("schedule_takes")


def finish_as(name):
    if show.FAILED:
        finish()
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
    print("PASS " + name)


if __name__ == "__main__":
    try:
        main()
    finally:
        for one in show.DAEMONS:
            if one.p.poll() is None:
                one.p.kill()
