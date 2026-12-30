"""The GOs of schedule_cues_media.sh. Every picture says which clip and frame it is (schedule_media.py)."""
import json, os, subprocess, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import schedule_restart as show
from schedule_media import CELL, H, W, picture, read_header

WORK, BIN = os.environ["FM_WORK"], os.environ["FM_BIN"]
CLIPS, LENGTH = (11, 12, 13), 200     # input 11 plays clip 11, and so on
TITLE, GOES = 5, int(os.environ.get("CUE_GOES", "20"))
LATE = 15       # pictures that a movie may still show from its old place after a restart or a seek
fixed = lambda n: {"Fixed": {"input": {"value": n}}}


def cues():
    """Two cues for each GO: the first starts a clip, changes the title and waits; the second follows by itself."""
    out = []
    for n in range(GOES):
        a, b = CLIPS[n % 3], CLIPS[(n + 2) % 3]    # neither is on Program before
        pause = {"Wait": {"frames": 31 + n}} if n % 2 else {"Delay": {"millis": 1000 + 50 * n}}
        out.append({"id": 2 * n + 1, "name": "Start %d" % n, "auto_follow": True, "actions": [
            {"TitleText": {"input": fixed(TITLE), "field": 1, "text": text(n)}}, {"Media": {"input": fixed(a), "operation": "Restart"}}, {"Take": {"input": fixed(a)}},
            pause]})
        out.append({"id": 2 * n + 2, "name": "Follow %d" % n, "auto_follow": False, "actions": [
            {"Media": {"input": fixed(b), "operation": {"Seek": {"frame": 20 + n}}}}, {"Take": {"input": fixed(b)}}, {"Overlay": {"channel": 1 + n % 2 * 2, "input": fixed(TITLE)}}]})
    return out


def text(n): return "HHHHHHHH"[:1 + n % 8] + "." + str(n)


def build():
    bundle = show.BUNDLE
    subprocess.run([BIN + "/freemix-cli", "new", bundle, "--newsroom"], check=True, stdout=subprocess.DEVNULL)
    os.makedirs(bundle + "/assets", exist_ok=True)
    w = json.load(open(bundle + "/project.json"))
    p = w["project"]
    rate = {"num": 30, "den": 1}
    p["settings"]["frame_rate"] = rate
    p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
    for clip in CLIPS:
        subprocess.run(["ffmpeg", "-nostdin", "-v", "error", "-y", "-f", "rawvideo", "-pix_fmt", "gray", "-color_range", "tv", "-s", "%dx%d" % (W, H), "-r", "30", "-i", "-", "-c:v", "libx264", "-preset", "veryfast",
                        "-crf", "12", "-g", "15", "-bf", "0", "-pix_fmt", "yuv420p", "%s/assets/c%d.mp4" % (bundle, clip)], input=b"".join(picture(clip, n) for n in range(LENGTH)), check=True)
        row, strip = json.loads(json.dumps(p["inputs"][0])), json.loads(json.dumps(p["input_audio_strips"][0]))
        row.update(id={"value": clip}, name="Clip %d" % clip, kind={"Media": {"asset_uri": "asset://c%d.mp4" % clip}})
        strip["input"] = {"value": clip}
        p["inputs"].append(row)
        p["input_audio_strips"].append(strip)
    p["cue_lists"] = [{"id": 1, "name": "Show", "cues": cues()}]
    json.dump(w, open(bundle + "/project.json", "w"))


def pictures(path):
    """For each picture of the recording: (clip, frame) or None, and which pixels of the title's first line are lit."""
    child = subprocess.Popen(["ffmpeg", "-nostdin", "-v", "error", "-i", path, "-map", "0:v:0", "-vf", "scale=%d:%d:in_range=auto:out_range=full" % (W, H), "-pix_fmt", "gray",
                              "-fps_mode", "passthrough", "-f", "rawvideo", "-"], stdout=subprocess.PIPE)
    out = []
    while len(raw := child.stdout.read(W * H)) == W * H:
        row = raw[10 * W:11 * W]
        lit = frozenset(at for y in range(139, 153) for at in range(y * W + 24, y * W + 170) if raw[at] > 150)
        out.append((read_header([sum(row[i * CELL + 3:i * CELL + 7]) / 4 for i in range(32)]), lit))
    child.wait()
    return out


def forecast(d): return json.loads(d.cli("cue", "preview", "1", "--json").stdout)["reply"]["Preview"]["preview"]


def status(d): return json.loads(d.cli("cues", "1", "--json").stdout)["reply"]["List"]["status"]


def title(d):
    r = subprocess.run([BIN + "/freemix-cli", "agent", "call", "titles.get", json.dumps({"title": str(TITLE)}), "--control", "127.0.0.1:%d" % d.control, "--grant", "graphics-read"],
                       capture_output=True, text=True, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=show.ADMIN))
    return json.loads(r.stdout)["fields"][0]["text"]


def expect(good, text):
    if not good:
        print("FAIL " + text, flush=True)
        sys.exit(1)


def order(d, *words):
    r = d.cli(*words, "--as-admin")
    expect(r.returncode == 0, "%s: %s" % (" ".join(words), r.stderr))


def go(d, n):
    """One GO, pressed or armed for a second later. What the preview said before it, after a comparison with the end."""
    said, before = forecast(d), status(d)
    steps = [(x["cue"], x["step"], x["does"], x["input"]) for x in said["steps"]]
    a, b = CLIPS[n % 3], CLIPS[(n + 2) % 3]
    expect(steps == [(2 * n + 1, 0, "TitleText", TITLE), (2 * n + 1, 1, "Media", a), (2 * n + 1, 2, "Take", a), (2 * n + 2, 0, "Media", b), (2 * n + 2, 1, "Take", b), (2 * n + 2, 2, "Overlay", TITLE)],
           "GO %d: the preview lists %s" % (n, steps))
    expect(not said["refused"] and not said["fault"] and not said["more"] and said["needs"]["edit"], "GO %d: the preview says %s" % (n, said))
    if n == 0:
        r = d.cli("cue", "go", "1", token=show.OPERATOR)
        expect(r.returncode != 0 and "also edits the project" in r.stderr and status(d) == before, "an operator without the right to edit: %s" % r.stderr)
    armed = n % 2 == 1
    if armed: order(d, "cue", "arm", "1", "in:1s")
    else: order(d, "cue", "go", "1")
    end = time.time() + 20
    while True:
        now = status(d)
        if now["standby"] == said["standby"] and now["waiting"] is None and now["armed"] is None and 2 * n + 2 in now["played"] + [now["live"]]: break
        expect(time.time() < end and now["fault"] is None, "GO %d does not end: %s" % (n, now))
        time.sleep(0.1)
    after = forecast(d)["before"]
    expect(after == said["after"], "GO %d: the show is %s, the preview said %s" % (n, after, said["after"]))
    expect(title(d) == text(n), "GO %d: the title says %s" % (n, title(d)))
    time.sleep(1)       # of the second movie
    return armed, said


def main():
    build()
    d = show.Daemon()
    time.sleep(3)
    said = [go(d, n) for n in range(GOES)]
    print("PASS %d GOs: Program, Preview, overlays, standby and the title at the end of each are what the preview said; without the right to edit none starts" % GOES, flush=True)
    d.p.terminate()
    expect(d.p.wait(40) == 0, "the daemon ends with %s" % d.p.returncode)

    got = pictures(whole_film(d.record))
    # The unbroken stretches of one clip on Program: two for each GO.
    turns = []
    for i, (p, _) in enumerate(got):
        if p and (not turns or turns[-1][0] != p[0]): turns.append((p[0], i))
    want = [clip for n in range(GOES) for clip in (CLIPS[n % 3], CLIPS[(n + 2) % 3])]
    expect([c for c, _ in turns] == want, "Program went over %s, the previews said %s" % ([c for c, _ in turns], want))
    turns.append((None, len(got)))
    off, slow, texts = {True: [], False: []}, [], []
    for n, (armed, p) in enumerate(said):
        first, second = turns[2 * n][1], turns[2 * n + 1][1]
        off[armed].append(second - first - p["steps"][4]["in_frames"])
        for k, start in ((2 * n, 0), (2 * n + 1, 20 + n)):
            frames = [q for q, _ in got[turns[k][1]:turns[k + 1][1]]]
            clip = want[k]
            at = next((i for i, q in enumerate(frames) if q == (clip, start)), None)
            expect(at is not None and at <= LATE, "GO %d: clip %d does not play from its frame %d: %s" % (n, clip, start, frames[:LATE + 1]))
            slow.append(at)
            play = frames[at:at + 25]
            expect(len(play) == 25 and all(q and 0 <= q[1] - r[1] <= 2 for r, q in zip(play, play[1:])) and play[-1][1] - start >= 20, "GO %d: clip %d does not run on: %s" % (n, clip, play))
        # The overlay is on from the first follow-up on; its text changes with the first take, and at no other time.
        changes = [i for i in range(first - 10 if n else first, turns[2 * n + 2][1] - 10) if got[i][1] != got[i - 1][1]]
        if n: expect(changes == [first], "GO %d: the text on Program changes at %s, the take is at %d" % (n, changes, first))
        texts.append(got[second + 5][1])
    expect(len(set(texts)) == GOES and min(map(len, texts)) > 10, "%d different texts were seen on Program, %s pixels" % (len(set(texts)), [len(t) for t in texts]))
    print("PASS the recording shows %d clips started or sought by a cue, each running from the frame that was asked for (at most %d pictures after its take), and %d title texts, each changed on the picture of the take" % (len(slow), max(slow), GOES), flush=True)
    print("  pictures between the first take and the follow-up, less than what the preview said: armed %s, pressed %s; clips came %s pictures after their takes" % (off[True], off[False], slow), flush=True)
    expect(set(off[True]) == {0}, "an armed GO: the follow-up came %s pictures off the preview" % off[True])
    # A pressed GO counts its waits from the first picture that shows it (fault F74), so it keeps them whole as well.
    expect(set(off[False]) == {0}, "a pressed GO: the follow-up came %s pictures off the preview" % off[False])
    print("PASS the follow-up came on the frame of the preview after %d armed GOs and after %d pressed ones" % (len(off[True]), len(off[False])), flush=True)


try: main()
finally:
    for d in show.DAEMONS:
        if d.p.poll() is None:
            d.p.kill()
            d.p.wait()
