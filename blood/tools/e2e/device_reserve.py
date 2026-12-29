"""What device_reserve.sh needs: its tone, its project, the report's row, and the verdict."""
import array
import copy
import glob
import json
import math
import sys

RATE = 48000


def tone(path):
    one = array.array("f")
    for i in range(RATE):  # whole periods
        one.extend([0.1 * math.sin(2 * math.pi * 440 * i / RATE)] * 2)
    with open(path, "wb") as f:
        f.write(one.tobytes())


def project(path):
    with open(path) as f:
        doc = json.load(f)
    p = doc.get("project", doc)
    row, strip = p["inputs"][0], copy.deepcopy(p["input_audio_strips"][0])
    row.update(name="Desk", kind={"SystemAudio": {"config": {"device": "pulse:fm_desk.monitor", "backend": "Auto", "monitor": True}}})
    strip["state"].update(follow_video=False, muted=False)
    p["input_audio_strips"][0] = strip
    p["settings"]["video"]["dims"] = {"width": 320, "height": 180}
    with open(path, "w") as f:
        json.dump(doc, f)


def row_of(path):
    with open(path) as f:
        rows = [r for r in json.load(f)["inputs"] if r["input"] == 1]
    return rows[0]


def holes(path):
    """Silence of 16 frames or more after the first sound and before the last, as (first frame, frames)."""
    data = array.array("f")
    with open(path, "rb") as f:
        raw = f.read()
    data.frombytes(raw[: len(raw) // 8 * 8])
    left = data[0::2]
    loud = [i for i, v in enumerate(left) if abs(v) > 1e-3]
    if len(loud) < RATE:
        return None, 0
    return [(a + 1, b - a - 1) for a, b in zip(loud, loud[1:]) if b - a > 16 + 2], loud[-1] - loud[0]


def judge(work, new_block, read_piece):
    first, changed, before, after = [row_of("%s/%s.json" % (work, n)) for n in ("first", "changed", "before", "after")]
    missing = [r.get("device_missing_frames") for r in (first, changed, before, after)]
    if None in missing:
        print("  the report does not say what is missing:", missing)
        return 1
    names = glob.glob(work + "/rec/freemix-session-*.json")
    if len(names) != 1:
        print("  session files:", names)
        return 1
    with open(names[0]) as f:
        session = json.load(f)
    given, _ = holes(work + "/monitor.f32")
    kept, length = holes(work + "/desk.f32")
    if given is None or kept is None:
        print("  no sound in", "the monitor" if given is None else "the recording")
        return 1
    dry = session.get("dry", [])
    fps = session["fps_num"] / session["fps_den"]
    start = min(f["start"] for f in session["files"] if f.get("start") is not None)
    print("  recording: %.1f s of sound, holes (s, frames) %s" % (length / RATE, [(round(a / RATE, 2), n) for a, n in kept]))
    print("  session file:", dry)
    print("  missing frames with 1,024, just after the change, with 2,048, after the stop: %s" % missing)
    if given:
        print("NO VERDICT: the player itself left holes in the device's sound:", given[:8])
        return 75
    bad = []
    if missing[0] != 0:
        bad.append("the device ran dry with 1,024 frames")
    if missing[1] - missing[0] > new_block + read_piece:
        bad.append("the change cost more than PipeWire's new block and a piece of FFmpeg's, %d + %d frames" % (new_block, read_piece))
    if missing[2] != missing[1]:
        bad.append("the device ran dry with 2,048 frames, later than 4 s after the change")
    # 400 ms are 19,200 frames. What waited covers a part of them; the script says how much is known of this limit.
    if missing[3] - missing[2] < 13000:
        bad.append("the report does not tell of the whole stop")
    if not kept or not dry:
        bad.append("no hole was heard or listed, so nothing was proven")
    places = [((d["start"] - start) / fps, (d["end"] - start) / fps, d["samples"]) for d in dry if d["input"] == 1]
    for at, n in kept:
        if not any(a - 0.1 <= at / RATE <= b + 0.1 for a, b, _ in places):
            bad.append("the hole at %.2f s is not in the session file" % (at / RATE))
    # The edges are faded for 1 ms, and the threshold above takes a little of that for silence.
    heard, listed = sum(n for _, n in kept), sum(n for _, _, n in places)
    if abs(heard - listed) > 100 * max(1, len(kept)):
        bad.append("%d frames are silent and %d are listed" % (heard, listed))
    if listed != missing[3]:
        bad.append("the report and the session file differ")
    for line in bad:
        print("  WRONG:", line)
    return 1 if bad else 0


if __name__ == "__main__":
    what = sys.argv[1]
    if what == "tone":
        tone(sys.argv[2])
    elif what == "project":
        project(sys.argv[2])
    elif what == "row":
        sys.exit(0 if eval(sys.argv[3], {"r": row_of(sys.argv[2]), "print": print}) else 1)
    elif what == "judge":
        sys.exit(judge(sys.argv[2], int(sys.argv[3]), int(sys.argv[4])))
