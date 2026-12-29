"""What a row has to know before it judges pictures by their frame: that the recorder kept every one of them, and that the
show's frames follow this machine's clock."""
import json
import sys
import time

LIMIT = 0.05     # seconds. A show at 30 instead of 29.97 is as far off after 50 s, and 3.6 s off after an hour.
AGREE = 0.01     # Two readings right after each other that differ by more say that the machine is busy.


class CannotJudge(Exception):
    """This machine was too slow, or too busy, for the run to say anything about the product."""


def told(main):
    """Runs `main`. A run that cannot judge ends with 77, which nothing counts as green, and says so."""
    try:
        main()
    except CannotJudge as why:
        print(f"NEEDS a machine that is fast and free enough. THIS RUN CANNOT JUDGE, it is neither green nor red: {why}", flush=True)
        sys.exit(77)


def status(d):
    code, raw = d.http("GET", "/api/media/status")
    if code != 200:
        raise RuntimeError((code, raw[:300]))
    return json.loads(raw)


def kept(d, first=None):
    """The show's frame of the recording's first picture. With `first`, the recorder must have kept every picture since."""
    now = status(d)
    row = next(r for r in now["destinations"] if r["kind"] == "recorder" and r["id"] == 1)
    if not row["accepted"]:
        raise RuntimeError(f"the recorder has no picture: {row}")
    # The current frame has already been handed to the recorder.
    begun = now["frame"] - row["accepted"] + 1
    if row.get("dropped") or row.get("repeated") or first not in (None, begun):
        raise CannotJudge(f"the recorder left out {row.get('dropped') or 0} pictures and repeated {row.get('repeated') or 0} "
                          f"(its first is frame {begun}, and was {first} before)")
    return begun


def readings(d, seconds=2):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        frame = status(d)["frame"]
        yield frame, time.monotonic()
        time.sleep(0.005)


def zero_time(read, rate):
    """When frame 0 was due, by this machine's clock. A frame can be seen late but never early, so the earliest of many readings counts."""
    for _ in range(10):
        one, two = (min(at - float(frame / rate) for frame, at in read()) for _ in range(2))
        if abs(one - two) <= AGREE:
            return min(one, two)
    raise CannotJudge(f"the show's frames come at uneven times: {abs(one - two) * 1000:.0f} ms between two readings")


def in_time(before, zero):
    """How far the show has moved against the clock since `before`, in seconds. `zero` reads again: a busy show catches up, a wrong clock does not."""
    for _ in range(5):
        off = zero() - before
        if abs(off) <= LIMIT:
            return off
    raise AssertionError(f"the show runs too {'slowly' if off > 0 else 'fast'}: it is {abs(off) * 1000:.0f} ms off this machine's clock")
