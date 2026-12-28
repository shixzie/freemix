"""See talk_posts.sh. The words are a tone, so a silence inside one is a hole that the daemon made: the packets of the
intercom channel are numbered, and none may be missing. A word ends in silence while its key is still down, so all of it
has to be heard: a cut beginning, a cut end and a part taken out of the middle each make it shorter than what was sent.
The position in a packet is the mixer's, which goes on whatever the microphone's queue loses: it shows lost ticks only.
All times are of this computer's one clock."""
import random, statistics
from intercom_daemon import *

FPS, WORDS = int(os.environ["FM_RTC_FPS"]), int(os.environ.get("FM_WORDS", "25"))
SIZES = (960, 1920, 2880)
# What the script itself makes the posts late by, and what the queue is made to stand.
LATE, STANDS, SHY = 0.007, 0.010, 100 / 32768
# In posts of 20 ms every third one comes this late instead and the others on time: by the model one word in seven has a
# hole at 60 then, if the first post has to wait for the second one and no silence goes before it.
THIRD = 0.009
# The queue reads up to 0.5 per cent faster or slower, and the first samples rise from zero.
EVEN = 12


class Poster(Operator):
    """A client whose posts have `size` frames and come up to LATE s after they were made, each for itself, but those
    of 20 ms as THIRD says. With a key down the tone is there from the first post on."""
    size, dice, down = 960, random.Random(7), False

    def __init__(self, studio):
        super().__init__(studio)
        self.first_of, self.lates, self.loud, self.refused = {}, {}, {}, []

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
                    lag = self.dice.random() * LATE
                    if size == SIZES[0]:
                        lag = 0 if made // size % 3 else THIRD
                    time.sleep(max(0, due + lag - time.monotonic()))
                    if key != self.key:
                        break
                    down = self.down
                    level = 0.25 if down else 0.0
                    pcm = b"".join(struct.pack("<h", int(32767 * level * math.sin(2 * math.pi * OPERATOR * (self.frame + i) / 48000))) for i in range(size))
                    late, first = time.monotonic() - due, time.time() - (time.monotonic() - due) - size / 48000
                    got = self.ask({"Exchange": {"lease": self.lease, "key": key, "sound": {"first_frame": self.frame, "pcm": base64.urlsafe_b64encode(pcm).decode().rstrip("=")}}})
                    self.frame += size
                    why = got["Sound"]["0"]["dropped"]
                    if why and why != "Key" and why != "Off":
                        self.refused.append(why)
                    if not why and down:
                        self.first_of.setdefault(key, first)
                        self.loud[key] = self.loud.get(key, 0) + size
                        self.lates.setdefault(key, []).append(late)
        except (Failed, OSError, ValueError, KeyError) as e:
            self.why = repr(e)

    def word(self, seconds):
        """The key goes up when all of the word is out of every queue. Returns the word's key."""
        self.down = True
        self.talk(1, True)
        key = self.key
        time.sleep(seconds)
        self.down = False
        time.sleep(0.4)
        self.talk(1, False)
        time.sleep(0.2)
        return key


def holes(packets):
    """Of one word: when its first loud sample was in the listener's hands, where that would be played, and every silence
    of half a millisecond or more before its last loud one, in ms."""
    rows = [(now, i, v / 32768) for now, _, p in packets for i, v in enumerate(p)]
    loud_at = [n for n, (_, _, v) in enumerate(rows) if abs(v) > SHY]
    if not loud_at:
        return None, [], 0
    now = rows[loud_at[0]][0]
    gaps = [(b - a) / 48 for a, b in zip(loud_at, loud_at[1:]) if b - a > 24]
    return now, gaps, (loud_at[-1] + 1 - loud_at[0]) / 48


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
        waits, longest, parts, first, counted = [], 0.0, [], "", daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        for n in range(WORDS + 1):
            at = len(listener.packets)
            key = desk.word(1.2 + dice.random() * 0.1)
            if desk.why or listener.why or desk.refused:
                raise Failed("the client or the listener broke off: %s %s %s" % (desk.why, listener.why, desk.refused[:3]))
            now, gaps, length = holes(listener.packets[at:])
            if now is None or key not in desk.first_of:
                raise Failed("word %d in posts of %d ms is not heard at all" % (n, size // 48))
            lates = desk.lates[key]
            late = max(lates) - lates[0] > STANDS
            lacks = desk.loud[key] / 48 - length
            # The first word of a size sizes the queue. It has to be whole like the others, and is told apart from them.
            if n == 0:
                first = "not judged" if late else "with a hole of %.1f ms" % max(gaps) if gaps else "%.0f ms short" % lacks if abs(lacks) > EVEN else "whole"
                if not late and first != "whole":
                    bad.append("the first word in posts of %d ms is %s" % (size // 48, first))
                continue
            if late:
                busy += 1
                continue
            judged += 1
            broken += bool(gaps)
            longest = max([longest] + gaps)
            waits.append((now - desk.first_of[key]) * 1000)
            if abs(lacks) > EVEN:
                parts.append(lacks)
        told = daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        starts[size] = statistics.median(waits) if waits else 0
        print("  %d fps, posts of %d ms: %d of %d words with a hole (longest %.1f ms), %d not as long as they were said (%.0f ms at most), heard after %.0f ms (median, %.0f to %.0f), the first word %s, the daemon counts %s, %d words not judged because this client was late"
              % (FPS, size // 48, broken, judged, longest, len(parts), max(map(abs, parts), default=0), starts[size], min(waits, default=0), max(waits, default=0),
                 first, "nothing" if told is None else told - (counted or 0), busy), flush=True)
        if judged < WORDS * 0.6:
            bad.append("only %d of %d words in posts of %d ms could be judged" % (judged, WORDS, size // 48))
        if broken:
            bad.append("%d of %d words in posts of %d ms have a hole" % (broken, judged, size // 48))
        if parts:
            bad.append("%d of %d words in posts of %d ms are not as long as they were said" % (len(parts), judged, size // 48))
        # Every word may meet the ticks and this listener's questions (20 ms each, and a packet) at another moment.
        odd = [w for w in waits if abs(w - starts[size]) > 1000 / FPS + 40]
        if odd:
            bad.append("%d words in posts of %d ms are heard after %.0f ms instead of %.0f" % (len(odd), size // 48, max(odd), starts[size]))
        if told is None:
            bad.append("the daemon has no count of the holes")
        elif broken and told == (counted or 0):
            bad.append("the daemon counts no hole for them")
        # A longer post waits for its own length and for the queue that it needs: 50 ms by calculation at most.
        if starts[size] - starts[SIZES[0]] > 75:
            bad.append("posts of %d ms are heard %.0f ms after those of 20 ms" % (size // 48, starts[size] - starts[SIZES[0]]))
    after = daemon_says(studio, *show)
    print("  the daemon's show: " + ", ".join("%s %s -> %s" % (k, before.get(k), after.get(k)) for k in show), flush=True)
    skips = sum(b[1] - a[1] != 960 for a, b in zip(listener.packets, listener.packets[1:]))
    if skips:
        bad.append("the channel's position jumps %d times" % skips)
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
