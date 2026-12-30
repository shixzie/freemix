"""The case of replay_recorded.sh."""
import json, os, sys, time
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
import replay_export as rx
import replay_speed as speed
from url_lib import server

DECK, CAM, SECONDS = speed.DECK, speed.CAM, 5
HOLD = os.environ.get("RECORDED_HOLD") == "1"
if "RECORDED_SIZE" in os.environ:
    speed.SIZE = tuple(map(int, os.environ["RECORDED_SIZE"].split("x")))
SOUND_APART_MS = 100  # Between the first new picture and the first sound of a play.


class Daemon(speed.Daemon):
    """The cameras' own sound stays off Program, so that only the deck is heard there. Their files keep it."""

    def launch(self):
        path = self.bundle + "/project.json"
        with open(path) as f:
            whole = json.load(f)
        for strip in whole["project"]["input_audio_strips"]:
            if strip["input"]["value"] in rx.CAMS:
                strip["state"]["muted"] = True
        with open(path, "w") as f:
            json.dump(whole, f)
        super().launch()


def check(what, good, detail=""):
    return rx.check(f"{speed.named('recorded')}: {what}", good, detail)


def play(d):
    """Plays 5 s that ended 2 s ago, from the camera's file that is still being recorded."""
    m = d.session()
    at = rx.number(m["start_timecode"]) + round((time.time() - m["start_unix_ms"] / 1000 - SECONDS - 2) * rx.FPS)
    r = d.do("replay", "capture-recorded", m["session"], rx.label(at), rx.label(at + SECONDS * rx.FPS), "--inputs", CAM)
    events = d.status()["events"]
    if not check("an event is made of a file that is still being recorded", r.returncode == 0 and len(events) == 1, r.stderr[-200:]):
        return False
    d.do("replay", "cue", DECK, events[0]["id"], "--angle", CAM)
    d.switch("preview", input=DECK)
    d.switch("cut")
    time.sleep(1.5)
    good = d.do("replay", "play", DECK, "--speed", 100).returncode == 0
    if HOLD:
        time.sleep(2)
        d.do("replay", "pause", DECK)
        time.sleep(1)
        d.do("replay", "play", DECK, "--speed", 100)
    time.sleep(SECONDS + 1)
    return check("the deck plays it", good)


def heard(program, camera, start, first, frames):
    """A play's sound on Program against the camera's file, from the picture `start` of one and `first` of the other."""
    hz, x, y = rx.CAMS[CAM], rx.sound(program), rx.sound(camera)
    # A deck that stands is silent, so the tone tells when the sound began.
    began = next((i for i in range(max(0, start - 15) * 1600, (start + 15) * 1600, 240) if rx.tone(x[i:i + 240], hz) > rx.TONE_PEAK / 2), None)
    if began is None:
        return None
    pairs = []
    for i in range(3 * 1600, (frames - 3) * 1600 - 960, 960):
        pairs.append(tuple(rx.wave(part[at * 1600 + i:at * 1600 + i + 960], hz) for part, at in ((x, start), (y, first))))
    if not pairs:
        return None
    # Sound and picture may be apart by the same time all along. Left out or repeated sound changes that time.
    shift = sum(a * b.conjugate() for a, b in pairs)
    shift /= abs(shift) or 1
    other = max(rx.tone(x[(start + 3) * 1600:(start + frames - 3) * 1600], v) for c, v in rx.CAMS.items() if c != CAM)
    return began / 48 - start * 1000 / rx.FPS, len(pairs), max(abs(a - b * shift) for a, b in pairs), min(abs(a) for a, _ in pairs), other


def judge(d):
    files = {("Program" if "Program" in f["role"] else f["role"]["Iso"]["input"]): whole_film(f"{d.dir}/rec/{f['file']}") for f in d.session()["files"]}
    live = [(i, n[1]) for i, n in enumerate(rx.file_numbers(files[CAM])) if n]
    seen = [(i, n[1]) for i, n in enumerate(rx.file_numbers(files["Program"])) if n and n[0] == CAM]
    shown = [n for _, n in seen]
    if not check("Program shows the play, and only forward", len(set(shown)) > 1 and shown == sorted(shown), f"{len(shown)} pictures"):
        return
    count, odd, same = speed.judge(shown, [n for _, n in live], 1, 1)
    check("every picture is shown once", same and count > (SECONDS - 1) * rx.FPS,
             f"{count} compared; {sum(h > w for _, h, w in odd)} too often, {sum(h < w for _, h, w in odd)} too seldom {odd[:6]}")
    # From the last time that the deck showed its first picture to the first time that it showed its last one.
    start = next(a[0] for a, b in zip(seen, seen[1:]) if b[1] != shown[0])
    end = next(i for i, n in seen if n == shown[-1])
    got = heard(files["Program"], files[CAM], start, max(i for i, n in live if n == shown[0]), end - start)
    if not check("the play is heard", got is not None):
        return
    late, count, apart, least, other = got
    check("its sound begins with its pictures", abs(late) <= SOUND_APART_MS, f"{late:.0f} ms after them, at most {SOUND_APART_MS} apart")
    check("its sound is the file's, whole and as loud", apart < 0.02 and count > 40 * SECONDS,
             f"{count} pieces of 20 ms, differ by {apart:.4f} at most of {rx.TONE_PEAK}, least tone {least:.3f}")
    check("no other camera is heard in it", other < 0.005, f"{other:.4f}")


def main():
    what = [(speed.named("recorded"), "the pictures and the sound of a play from a camera's file that is still being recorded")]
    speed.note(what)
    os.makedirs(f"{rx.WORK}/music", exist_ok=True)
    mtx = server(rx.WORK, rx.CONFIG)
    cams, d = [rx.Camera(c) for c in rx.CAMS], None
    try:
        time.sleep(3)
        d = Daemon("recorded")
        # An input shows its first picture for a while and then catches up. That is not what is judged here.
        time.sleep(18)
        played = play(d)
        ended = check("the daemon ends in order", d.stop() == 0)
        if played and ended:
            judge(d)
    finally:
        if d and d.p.poll() is None:
            d.p.kill()
            d.p.wait()
        for c in cams:
            c.stop()
        mtx.kill()
    speed.note(what)
    if rx.FAILED:
        print("failed: " + ", ".join(rx.FAILED))
        raise SystemExit(1)


if __name__ == "__main__":
    main()
