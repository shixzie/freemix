"""What the control room's viewers cost a show with real sources: repeated and lost pictures in its recording, and CPU.

The same recording with 0, 1, 4 and 16 viewers, in the order given by FM_ROOM_CROWDS. Uses the daemon of web_room_show.py.
"""
import os, sys, time
from program_film import whole_film
os.environ.setdefault("FM_ROOM_SECONDS", "60")
from soak_media import codes
from web_cdp import WORK, Failed, check
from web_room_load import Viewer, cpu, login
import web_room_show as show_script

HOLD = float(os.environ.get("FM_ROOM_HOLD", "20"))
crowds = [int(n) for n in os.environ.get("FM_ROOM_CROWDS", "0,1,4,16,0").split(",")]


def main():
    show = show_script.Show()
    try:
        jars = [login(show, role) for role in ("operator", "viewer", "operator", "viewer")]
        time.sleep(3)
        rows, begun = [], None
        code, got = show.api("POST", "/api/record/start", {"recorder": 1, "idempotency_key": "cost-start"})
        if code != 200:
            raise Failed("no recording: %s %s" % (code, got))
        begun = time.monotonic()
        if os.environ.get("FM_ROOM_HLS"):
            show.api("POST", "/api/stream/start", {"target": 2, "idempotency_key": "cost-hls"})
        for count in crowds:
            crowd = [Viewer(show, jars[n // 4], "p%d" % n) for n in range(count)]
            [one.start() for one in crowd]
            time.sleep(1.5)
            used, start = cpu(show.child.pid), time.monotonic()
            if os.environ.get("FM_ROOM_OVERLAY"):
                for turn in range(int(HOLD / 4)):
                    for on in (True, False):
                        code, got = show.api("POST", "/api/overlays", {"channel": 1, "source": 16, "active": on, "duration_ms": 500, "idempotency_key": "cost-%.3f-%d-%s" % (start, turn, on)})
                        if code != 200:
                            raise Failed("no overlay: %s %s" % (code, got))
                        time.sleep(2)
            else:
                time.sleep(HOLD)
            end = time.monotonic()
            rows.append((count, start - begun, end - begun, (cpu(show.child.pid) - used) / (end - start) * 100, sum(v.pictures for v in crowd) / max(1, count) / (HOLD + 1.5)))
            for one in crowd:
                one.on = False
            [one.join(5) for one in crowd]
            time.sleep(1)
    finally:
        show.stop()
    files = [f for f in os.listdir(show.record) if f.endswith(".mp4")]
    seen = codes(whole_film(os.path.join(show.record, files[0])))
    found = []
    for count, start, end, load, rate in rows:
        part = seen[int(start * 30) + 15:int(end * 30) - 15]
        held = sum(1 for a, b in zip(part, part[1:]) if a and b and a[1] == b[1])
        gone = sum(b[1] - a[1] - 1 for a, b in zip(part, part[1:]) if a and b and 1 < b[1] - a[1] < 60)
        found.append((count, held + gone, len(part)))
        if len(part) < HOLD * 25 or sum(1 for one in part if one) < len(part) * 0.9:
            raise Failed("the recording does not show the clip while %d watched" % count)
        print("  info %2d viewers: %d repeated, %d lost of %d; daemon %.0f %% of one core; %.1f pictures/s each" % (count, held, gone, len(part), load, rate), flush=True)
    alone = max(bad / of for count, bad, of in found if count == 0)
    worst = max(bad / of for count, bad, of in found if count)
    check("viewers cost the recording nothing", worst <= alone + 0.005, "%.2f %% of its pictures repeated or lost with viewers, %.2f %% without" % (worst * 100, alone * 100))
    print("PASS web_room_cost")


try:
    main()
except Failed as why:
    print("FAIL %s" % why)
    sys.exit(1)
