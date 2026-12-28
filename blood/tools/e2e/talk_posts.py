"""See talk_posts.sh. The words are a tone, so a silence inside one is a hole that the daemon made: the packets of the
intercom channel are numbered, and none may be missing. All times are of this computer's one clock."""
import random, statistics
from intercom_daemon import *

FPS, WORDS = int(os.environ["FM_RTC_FPS"]), int(os.environ.get("FM_WORDS", "25"))
SIZES = (960, 1920, 2880)
# What the script itself makes the posts late by, and what the queue is made to stand.
LATE, STANDS, SHY = 0.007, 0.010, 100 / 32768


class Poster(Operator):
    """A client whose posts have `size` frames and come up to LATE s after they were made, each for itself. With a
    key down the tone is there from the first post on."""
    size, dice, down = 960, random.Random(7), False

    def __init__(self, studio):
        super().__init__(studio)
        self.first_of, self.lates, self.refused = {}, {}, []

    def run(self):
        began = time.monotonic()
        try:
            while self.on:
                # No word begins at the same place of a tick as the one before. The client says that it left a gap.
                begin = time.monotonic() + self.dice.randrange(960) / 48000
                self.frame = max(self.frame, int((begin - began) * 48000))
                made, key, size = 0, self.key, self.size
                while self.on and key == self.key and size == self.size:
                    made += size
                    due = begin + made / 48000
                    time.sleep(max(0, due + self.dice.random() * LATE - time.monotonic()))
                    if key != self.key:
                        break
                    level = 0.25 if self.down else 0.0
                    pcm = b"".join(struct.pack("<h", int(32767 * level * math.sin(2 * math.pi * OPERATOR * (self.frame + i) / 48000))) for i in range(size))
                    late, first = time.monotonic() - due, time.time() - (time.monotonic() - due) - size / 48000
                    got = self.ask({"Exchange": {"lease": self.lease, "key": key, "sound": {"first_frame": self.frame, "pcm": base64.urlsafe_b64encode(pcm).decode().rstrip("=")}}})
                    self.frame += size
                    why = got["Sound"]["0"]["dropped"]
                    if why and why != "Key" and why != "Off":
                        self.refused.append(why)
                    if not why and self.down:
                        self.first_of.setdefault(key, first)
                        self.lates.setdefault(key, []).append(late)
        except (Failed, OSError, ValueError, KeyError) as e:
            self.why = repr(e)

    def press(self, on):
        self.down = on
        self.talk(1, on)


def holes(packets):
    """Of one word: when its first loud sample was in the listener's hands, where that would be played, and every silence
    of half a millisecond or more before its last loud one, in ms."""
    rows = [(now, i, v / 32768) for now, _, p in packets for i, v in enumerate(p)]
    loud_at = [n for n, (_, _, v) in enumerate(rows) if abs(v) > SHY]
    if not loud_at:
        return None, [], 0
    now, _, _ = rows[loud_at[0]]
    gaps = [(b - a) / 48 for a, b in zip(loud_at, loud_at[1:]) if b - a > 24]
    return now, gaps, (loud_at[-1] - loud_at[0]) / 48


def daemon_says(studio, *names):
    rows = [line.split() for line in studio.cli("stats").splitlines()]
    return {r[0]: int(r[1]) for r in rows if r and r[0] in names and len(r) > 1 and r[1].isdigit()}


def posts(held):
    studio = Crew("posts", [5], extra=[])
    held.append(studio.stop)
    studio.cli("intercom", "set", 1, "name=Crew", "page=on")
    listener = Listener(studio, 1)
    listener.start()
    held.append(lambda: setattr(listener, "on", False))
    desk = Poster(studio)
    desk.start()
    held.append(lambda: setattr(desk, "on", False))
    wait("the listener gets packets", 10, lambda: len(listener.packets) > 50, 0.05)
    show = ("show.late", "show.skipped", "show.work_p95", "show.budget")
    before = daemon_says(studio, *show)
    bad, starts, dice = [], {}, random.Random(11)
    for size in SIZES:
        desk.size = size
        broken = judged = busy = 0
        waits, longest, counted = [], 0.0, daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        for n in range(WORDS + 1):
            at = len(listener.packets)
            desk.press(True)
            key = desk.key
            time.sleep(1.2 + dice.random() * 0.1)
            desk.press(False)
            time.sleep(0.35)
            if desk.why or listener.why or desk.refused:
                raise Failed("the client or the listener broke off: %s %s %s" % (desk.why, listener.why, desk.refused[:3]))
            now, gaps, length = holes(listener.packets[at:])
            if now is None or key not in desk.first_of:
                raise Failed("word %d in posts of %d ms is not heard at all" % (n, size // 48))
            # The first word of a size may be the one that sizes the queue.
            if n == 0:
                continue
            lates = desk.lates[key]
            if max(lates) - lates[0] > STANDS:
                busy += 1
                continue
            judged += 1
            broken += bool(gaps)
            longest = max([longest] + gaps)
            waits.append((now - desk.first_of[key]) * 1000)
            if length < 900:
                bad.append("a word of 1.2 s in posts of %d ms is heard for %.0f ms" % (size // 48, length))
        told = daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        starts[size] = statistics.median(waits) if waits else 0
        print("  %d fps, posts of %d ms: %d of %d words with a hole (longest %.1f ms), heard after %.0f ms (median), the daemon counts %s, %d words not judged because this client was late"
              % (FPS, size // 48, broken, judged, longest, starts[size], "nothing" if told is None else told - (counted or 0), busy), flush=True)
        if judged < WORDS * 0.6:
            bad.append("only %d of %d words in posts of %d ms could be judged" % (judged, WORDS, size // 48))
        if broken:
            bad.append("%d of %d words in posts of %d ms have a hole" % (broken, judged, size // 48))
        if told is None:
            bad.append("the daemon has no count of the holes")
        elif broken and told == (counted or 0):
            bad.append("the daemon counts no hole for them")
        # A longer post waits for its own length and for the queue that it needs: 50 ms by calculation at most.
        if starts[size] - starts[SIZES[0]] > 75:
            bad.append("posts of %d ms are heard %.0f ms after those of 20 ms" % (size // 48, starts[size] - starts[SIZES[0]]))
    after = daemon_says(studio, *show)
    print("  the daemon's show: " + ", ".join("%s %s -> %s" % (k, before.get(k), after.get(k)) for k in show), flush=True)
    if listener.lost:
        bad.append("the listener lost %d packets" % listener.lost)
    if bad:
        raise Failed("; ".join(bad))


held = []
try:
    posts(held)
    print("PASS posts at %d fps" % FPS, flush=True)
except (Failed, OSError, subprocess.SubprocessError, ValueError, KeyError) as e:
    print("FAIL %s" % str(e)[:2000], flush=True)
    sys.exit(1)
finally:
    for close in reversed(held):
        try:
            close()
        except Exception as e:
            print("  NOTE closing: %r" % e, flush=True)
