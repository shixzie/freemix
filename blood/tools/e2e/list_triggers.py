"""The case of list_triggers.sh. Every picture of a clip says which clip and frame it is (schedule_media.py), and input 2 says nothing."""
import json, os, shutil, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from inputs_daemon_kit import runs
from schedule_media import H, W, picture, read_pictures
from schedule_restart import check, note

WORK, BIN, FPS, LIST = os.environ["FM_WORK"], os.environ["FM_BIN"], 30, 50
# Different lengths, so that a time from the start and one before the end cannot be taken for each other.
LENGTHS = {1: 90, 2: 105, 3: 81}
AWAY, BACK = 60, 10
# The reader reports a picture when it is delivered, and the action is on Program with a picture soon after.
LATE = 4


def movie(clip, frames):
    path = WORK + "/t%d.mp4" % clip
    subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", str(FPS), "-i", "-",
                    "-f", "lavfi", "-i", "sine=%d:r=48000:d=%.6f" % (300 + 60 * clip, frames / FPS), "-c:v", "libx264", "-preset", "veryfast", "-crf", "12", "-g", "15", "-bf", "0",
                    "-pix_fmt", "yuv420p", "-c:a", "aac", path], input=b"".join(picture(clip, n) for n in range(frames)), check=True)
    return path


def build():
    bundle = WORK + "/triggers.freemix"
    subprocess.run([BIN + "/freemix-cli", "new", bundle], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    rows = []
    for clip, frames in LENGTHS.items():
        shutil.copy(movie(clip, frames), bundle + "/assets/t%d.mp4" % clip)
        rows.append({"id": clip, "asset_uri": "asset://t%d.mp4" % clip})
    with open(bundle + "/project.json") as f:
        whole = json.load(f)
    p = whole["project"]
    rate = {"num": FPS, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
    row.update(id={"value": LIST}, name="List", kind={"Media": {"asset_uri": rows[0]["asset_uri"]}})
    strip["input"] = {"value": LIST}
    p["inputs"].append(row)
    p["input_audio_strips"].append(strip)
    p["media_lists"] = [{"input": {"value": LIST}, "list": {"items": rows, "options": {"auto_next": True}, "active": 1, "cycle": 0}}]
    p["main_mix"] = {"desired_program": {"value": LIST}, "desired_preview": {"value": 2}}
    p["shortcuts"] = [{"id": n, "name": name, "action": {"Actions": {"actions": [{"Take": {"input": {"Fixed": {"input": {"value": to}}}}}]}}}
                      for n, name, to in ((1, "Away", 2), (2, "Back", LIST))]
    with open(bundle + "/project.json", "w") as f:
        json.dump(whole, f)
    rules = WORK + "/rules.json"
    with open(rules, "w") as f:
        json.dump({"rules": [{"id": 1, "input": LIST, "event": {"PlaybackTime": {"frames": AWAY}}, "shortcut": 1},
                             {"id": 2, "input": LIST, "event": {"PlaybackRemaining": {"frames": BACK}}, "shortcut": 2},
                             # Longer than every item, so its time never comes.
                             {"id": 3, "input": LIST, "event": {"PlaybackRemaining": {"frames": 200}}, "shortcut": 1}]}, f)
    return bundle, rules


def ended(d, limit=60):
    end = time.time() + limit
    while time.time() < end:
        r = d.cli("list", "show", str(LIST), "--json")
        if r.returncode == 0 and json.loads(r.stdout)["ended"]:
            return True
        time.sleep(0.2)
    return False


def items(pictures):
    """[clip, first and last picture before the cut, pictures of the other input, first and last picture after it], in the order played."""
    out, away = [], 0
    for what, count in runs(pictures):
        if what is None:
            away += count
            continue
        clip, n = what
        if not out or out[-1][0] != clip:
            # The pictures of input 2 belong to the item that ran below them.
            out.append([clip, n, n, 0, None, None])
        elif away and out[-1][4] is None:
            out[-1][3:] = [away, n, n]
        else:
            out[-1][2 if out[-1][4] is None else 5] = n
        away = 0
    return out


def judge(got):
    first = next((i for i, p in enumerate(got) if p), None)
    if not check("the recording shows the list", first is not None, "%d pictures" % len(got)):
        return
    seen = items(got[first:])
    for row in seen:
        note("clip %d: pictures %d to %d, %d pictures of the other input, pictures %s to %s" % tuple(row))
    check("each item plays once in each of the two passes", [r[0] for r in seen] == [1, 2, 3, 1, 2, 3], [r[0] for r in seen])
    lates = []
    for turn, (clip, _, out, away, back, last) in enumerate(seen):
        name, whole = "pass %d, item %d" % (turn // 3 + 1, clip), LENGTHS[clip]
        # A picture is number n when n + 1 are delivered.
        late = out + 1 - AWAY
        if check("%s: Program is cut away 2 s into the item" % name, 0 <= late <= LATE and away > 0, "last picture %d, %d late" % (out, late)):
            lates.append(late)
        if not check("%s: and back before its end" % name, back is not None):
            continue
        late = back - (whole - BACK)
        if check("%s: 10 frames before its end" % name, 0 <= late <= LATE, "first picture %d of %d, %d late" % (back, whole, late)):
            lates.append(late)
        check("%s: its last picture is on Program" % name, last == whole - 1, last)
    check("twelve cuts, and none later than another by more than a picture", len(lates) == 12 and max(lates) - min(lates) <= 1, lates)


def main():
    show.BUNDLE, rules = build()
    d = show.Daemon("--input-triggers", rules)
    check("the list plays to its end", ended(d))
    r = d.cli("list", "select", str(LIST), "1")
    check("the first item is cued again", r.returncode == 0, (r.stderr or r.stdout).strip()[:300])
    time.sleep(1)
    check("the list plays to its end again", ended(d))
    d.p.terminate()
    check("the daemon ends", d.p.wait(40) == 0, d.p.returncode)
    judge(read_pictures(whole_film(d.record)))
    with open(d.log) as f:
        silent = [line.strip() for line in f if "did not act in item" in line]
    check("the log names the rule that stayed silent, once and with the item", len(silent) == 1 and "input trigger 3 did not act in item 1 of input %d: the item is too short" % LIST in silent[0], silent)


try:
    main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
print("FAIL %d check(s): %s" % (len(show.FAILED), "; ".join(show.FAILED)) if show.FAILED else "PASS list_triggers")
sys.exit(bool(show.FAILED))
