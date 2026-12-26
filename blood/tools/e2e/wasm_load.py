"""Eight endless modules against the frame clock of the real freemixd. Run by wasm_load.sh. frame_judge.py says what counts."""
import sys, time
from frame_judge import Frames
from wasm_daemon import CUTTER, SPIN, Show, Watcher, expect, judge, module, pace, passed, tag


def main():
    show = Show("load", media=("--sim",))
    frames = Frames(show)
    try: measure(show, frames)
    finally: frames.end()


def measure(show, frames):
    rate = show.status()["frame_rate_num"] / show.status()["frame_rate_den"]

    # A module that cuts every five frames keeps its time.
    show.script("script", "create", "--wasm", module("cutter"), str(CUTTER), "Cutter", "--as-admin")
    watcher = Watcher(show)
    show.script("script", "run", str(CUTTER))
    time.sleep(3)
    show.script("script", "stop", str(CUTTER))
    seen = watcher.end()
    cuts = sum(1 for a, b in zip(seen, seen[1:]) if a[1] != b[1])

    for i in range(8): show.script("script", "create", "--wasm", module("spin"), str(SPIN + i), "Spin %d" % i)
    time.sleep(256 / rate + 1.5)
    idle = pace(show, 6)
    watcher = Watcher(show)
    frames.begin(idle)
    for i in range(8): show.script("script", "run", str(SPIN + i))
    end, busy, ended = time.monotonic() + 12, {}, 0
    while time.monotonic() < end:
        for name, value in pace(show, 0.2).items(): busy[name] = max(busy.get(name, 0), value)
        # A loop that ended by its budget starts again, so that eight always run.
        for row in show.asked("scripts")["rows"]:
            if row["script"] >= SPIN and tag(row["run"]) not in ("waiting", "running"):
                show.script("script", "run", str(row["script"]))
                ended += 1
    watcher.end()
    state, words = frames.verdict("eight endless modules", busy)
    show.stop()
    if state == "none":
        print("NO VERDICT: " + words, flush=True)
        sys.exit(75)
    expect(state == "pass", words)
    expect(cuts >= 3 * rate / 5 * 0.6, "the second client saw only %d cuts in 3 s" % cuts)
    expect(ended >= 8, "only %d loops were ended by their budget" % ended)
    passed("a cutter made %d cuts in 3 s at %.4g frames/s" % (cuts, rate))
    passed("eight endless modules cost no frame by computing: worst tick %.2f of %.2f ms, %d loops ended by their budget; slowest read of the second client %.0f ms" % (busy["show.work_max"] / 1000, busy["show.budget"] / 1000, ended, watcher.slowest * 1000))
    passed(words)


if __name__ == "__main__": judge(main)
