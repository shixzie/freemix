"""The runs of replay_marks.sh: mark in, mark out and capture at once, MARKS_RUNS times with two stored cameras."""
import collections, os, re, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as rs
from url_lib import server

RUNS, SPAN, LOAD = int(os.environ.get("MARKS_RUNS", "200")), 0.8, int(os.environ.get("MARKS_LOAD", "0"))


def skipped(d):
    text = d.cli("stats", "--json").stdout
    found = re.search(r'"show\.skipped"[^}]*?(\d+)', text)
    return int(found[1]) if found else None


def main():
    rs.take(os.environ.get("MARKS_SHOW", ""))
    name = rs.named(f"marks{LOAD}")
    what = [(name, f"that no capture is refused, beside {LOAD} busy loops")]
    rs.note(what)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    burn = [subprocess.Popen([sys.executable, "-c", "while True: pass"]) for _ in range(LOAD)]
    try:
        time.sleep(3)
        d = rs.Daemon(f"marks{LOAD}")
        time.sleep(4)
        stored = d.status()["recorded"]
        rx.check(f"{name}: two cameras are stored", len(stored) == 2, stored)
        first, bad, late = skipped(d), collections.Counter(), []
        for n in range(RUNS):
            before = skipped(d)
            d.do("replay", "mark-in")
            time.sleep(SPAN)
            d.do("replay", "mark-out")
            r = d.cli("replay", "capture", "--name", f"Goal {n}")
            if r.returncode == 0:
                # Kept events would fill the store after some fifty, which is another case.
                d.do("replay", "delete", max(e["id"] for e in d.status()["events"]))
                continue
            text = (r.stderr + r.stdout).strip()
            bad[text] += 1
            time.sleep(1)
            again = d.cli("replay", "capture", "--name", f"Goal {n}")
            print(f"  {n}: {text[:260]} | after 1 s: {again.returncode == 0} {(again.stderr + again.stdout).strip()[:120]} | show skipped {before} -> {skipped(d)}")
            late.append(again.returncode == 0)
        print(f"  {RUNS} captures, {len(late)} refused, {sum(late)} of these accepted a second later; the show skipped {first} -> {skipped(d)} pictures; load {os.getloadavg()[0]:.0f} on {os.cpu_count()}")
        d.p.kill()
        d.p.wait()
    finally:
        for b in burn:
            b.kill()
        for c in cams:
            c.stop()
        mtx.kill()
    rs.note(what)
    rx.check(f"{name}: a capture right after its out mark is never refused", not late, f"{len(late)} of {RUNS}")
    if rx.FAILED:
        raise SystemExit(1)


main()
