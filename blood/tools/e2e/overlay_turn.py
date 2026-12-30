"""The run behind overlay_turn.sh.

A white bar comes and goes with a slow wipe over a numbered movie. Where its edge stands in a picture is the step of the wipe, and
the movie's number says how many ticks lie between two pictures. A press lands on whatever step the machine has come to: the judge
does not ask which. It asks that the edge never jumps, and that it turns only where it was told to."""
import json, math, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from schedule_media import H, W
from switcher_kit import WORK, Daemon, check, code, judged, luma, must, new_show, note, png, run

FPS, LENGTH, LONG = 15, 1500, 90                # the wipe takes six seconds
MARK, CARD, CHANNEL = 8, 9, 2
TOP, ROW = 162, 171                             # the bar lies below the movie's digits
STEP = W / LONG                                 # columns in a tick
CLIP = WORK + "/turn.mp4"


def card(p):
    png(WORK + "/turn.freemix/assets/bar.png", W, H, lambda x, y: (255, 255, 255, 255) if y >= TOP else (0, 0, 0, 0))
    one, sound = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    one.update(id={"value": CARD}, name="Bar", kind={"Image": {"config": {"asset_uri": "asset://bar.png"}}})
    sound["input"] = {"value": CARD}
    p["inputs"].append(one)
    p["input_audio_strips"].append(sound)


def edge(raw):
    """How many columns of the bar show, or None if the row is not a bar and then the movie."""
    row = [v > 160 for v in raw[ROW * W:(ROW + 1) * W]]
    count = sum(row)
    return count if all(row[:max(0, count - 3)]) and not any(row[count + 3:]) else None


def drawn(d):
    """Pictures drawn for the recorder. A tick that was left out moves neither the movie nor the wipe."""
    row = next(r for r in json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"] if (r["kind"], r["id"]) == ("recorder", 1))
    return row["accepted"] - row["repeated"]


def settle(d, pictures):
    until, end = drawn(d) + pictures, time.monotonic() + 120
    while drawn(d) < until:
        must("the show goes on", time.monotonic() < end, "%d pictures short after 120 s" % (until - drawn(d)))
        time.sleep(0.05)


def walk(shots):
    """`shots`: (number of the movie's picture, columns of the bar). (what is wrong, pictures missing or late, where the edge turned
    or came to rest, as steps)"""
    wrong, off, turns, way, still, last = [], 0, [], 0, 0, None
    for i, (number, have) in enumerate(shots):
        if number is None or have is None:
            wrong.append("picture %d shows no %s" % (i, "number" if number is None else "bar"))
            continue
        if last is None:
            last = (number, have)
            turns.append(have)
            continue
        by, moved = number - last[0], have - last[1]
        if by < 0:
            wrong.append("picture %d goes back from number %d to %d" % (i, last[0], number))
        far = (abs(moved) - by * STEP - 3) / STEP
        if far > 5:
            wrong.append("picture %d: the edge jumps from column %d to %d in %d tick(s)" % (i, last[1], have, by))
        elif far > 0:
            off += math.ceil(far)               # the movie waited, or a picture is not there
        off += max(0, by - 1)
        now = 0 if abs(moved) < 2 else 1 if moved > 0 else -1
        still = still + by if now == 0 else 0
        if still > 3 and 6 < have < W - 6:
            wrong.append("picture %d: the edge stands still at column %d" % (i, have))
            still = 0
        if now and now != way:
            if way:
                turns.append(last[1])
            way = now
        last = (number, have)
    return wrong, off, [round(t / STEP) for t in turns + ([last[1]] if last else [])]


def judge(shots, late):
    wrong, off, turns = walk(shots)
    for line in wrong[:6]:
        note("WRONG " + line)
    judged("the edge of the bar never jumps and never stands still on its way", wrong, off, off <= late, "%d pictures; it turned or ended at the steps %s of %d" % (len(shots), turns, LONG))
    middle = lambda step: 6 <= step <= LONG - 6
    cuts = "; it cuts, so there is no wipe to press into" if any("in 1 tick" in line and "from column 0 to %d " % W in line for line in wrong) else ""
    good = not cuts and len(turns) == 7 and all(abs(turns[k] - want) <= 2 for k, want in ((0, 0), (1, LONG), (3, LONG), (4, 0), (6, 0)))
    pressed = good and middle(turns[2]) and middle(turns[5])
    check("it comes, goes, is called back on its way, goes, comes and is put off on its way", pressed,
          "%s%s" % (turns, cuts or ("; a press came after the end of the wipe, so nothing is known of it" if good and not pressed else "")))


def main():
    bundle = new_show("turn", FPS, [(1, "Movie", MARK, LENGTH, 0), (2, "Other", 14, 60, 0)], 1, 2, card)
    d = Daemon(bundle, "--record-program", CLIP)
    d.order("overlayDesk.setTransition", channel=CHANNEL, transition="wipe", frames=LONG)
    d.post("/api/record/start", recorder=1)
    end = time.monotonic() + 40
    while not any((r["kind"], r["id"], r["state"]) == ("recorder", 1, "recording") for r in json.loads(d.http("GET", "/api/media/status", key="viewer")[1])["destinations"]):
        must("the recorder runs", time.monotonic() < end, d.tail())
        time.sleep(0.1)
    settle(d, FPS)
    name, third = "OverlayInput%d" % CHANNEL, LONG // 3
    d.post("/api/overlays", channel=CHANNEL, source=CARD, active=True)
    settle(d, LONG + 8)
    d.function(name + "Out")
    settle(d, third)
    d.function(name + "In", Input="Bar")        # called back
    settle(d, LONG + 8)
    d.post("/api/overlays", channel=CHANNEL, active=False)
    settle(d, LONG + 8)
    d.function(name + "In", Input="Bar")
    settle(d, third)
    d.post("/api/overlays", channel=CHANNEL, active=False)
    settle(d, LONG + 8)
    must("the orders are done before the movie ends", drawn(d) < LENGTH - FPS, drawn(d))
    d.stop()
    left_out = d.holes()
    note("the daemon's own counts: left out %s; late %s; movies without a picture %s; orders asked again %s" % (left_out, d.late, d.starved or "none", d.again or "none"))
    shots = []
    for raw in luma(whole_film(CLIP)):
        seen = code(raw)
        shots.append((seen[1] if seen and seen[0] == MARK else None, edge(raw)))
    judge(shots, d.late.get("recorder 1", 0) + d.starved.get(1, 0))


def self_test():
    """Recordings made up here: a good one passes, and each fault is refused."""
    def film(steps, start=20):
        return [(start + i, W * k // LONG) for i, k in enumerate(steps)]
    up, down, rest = (lambda a, b: list(range(a, b + 1))), (lambda a, b: list(range(a, b - 1, -1))), lambda k: [k] * 9
    way = lambda back, away: rest(0) + up(0, LONG) + rest(LONG) + down(LONG, back) + away + rest(LONG) + down(LONG, 0) + rest(0) + up(0, 31)
    good = film(way(58, up(59, LONG)) + down(30, 0) + rest(0))
    wrong, off, turns = walk(good)
    must("self-test: a good run is accepted", (wrong, off, turns) == ([], 0, [0, LONG, 58, LONG, 0, 31, 0]), (wrong[:3], off, turns))
    faults = {"a wipe that begins anew when it is called back": film(way(58, up(0, LONG)) + down(30, 0) + rest(0)), "one that is whole at once": film(way(58, []) + down(30, 0) + rest(0)),
              "one that goes off from the whole": film(way(58, up(59, LONG)) + down(LONG, 0) + rest(0)), "one that waits in the middle": film(way(58, [58] * 6 + up(59, LONG)) + down(30, 0) + rest(0))}
    for what, shots in faults.items():
        must("self-test: %s is refused" % what, walk(shots)[0], walk(shots))
    gone = good[:140] + good[142:]
    must("self-test: two missing pictures are counted, and are no fault of the wipe", walk(gone)[:2] == ([], 2), walk(gone))
    must("self-test: a picture without a number is refused", walk([(None, 0)] + good)[0])
    bar = lambda k: b"\x10" * (ROW * W) + b"\xeb" * k + b"\x58" * (W - k)
    must("self-test: the edge is found", [edge(bar(k)) for k in (0, 1, 160, W)] == [0, 1, 160, W])
    must("self-test: a bar with a hole is none", edge(b"\x10" * (ROW * W) + b"\xeb" * 50 + b"\x58" * 50 + b"\xeb" * 50 + b"\x58" * (W - 150)) is None)
    print("PASS self-test of overlay_turn", flush=True)


if __name__ == "__main__":
    run(*(("the self-test", self_test) if sys.argv[1:] == ["--self-test"] else ("overlay_turn", main)))
