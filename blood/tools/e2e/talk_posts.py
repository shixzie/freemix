"""See talk_posts.sh. The words are a tone, so a silence inside one is a hole that the daemon made: the packets of the
intercom channel are numbered, and none may be missing. A word ends in silence while its key is still down, so all of it
has to be heard: a cut beginning, a cut end and a part taken out of the middle each make it shorter than what was sent.
The position in a packet is the mixer's, which goes on whatever the microphone's queue loses: it shows lost ticks only.
All times are of this computer's one clock.
The sender is on time or begins anew, as Studio's (pkgs/routing/talkback_link.blood): sound that has waited for more than
120 ms is left out, never sent in one burst. A word that lacks some of it, or was late, is not judged but counted, by whose
fault it was. A question that the daemon leaves open for 2 s is a fault, and so is a refused post that came in time."""
import random, statistics
from intercom_daemon import *

FPS, WORDS = int(os.environ["FM_RTC_FPS"]), int(os.environ.get("FM_WORDS", "25"))
SIZES = (960, 1920, 2880)
# What the script itself makes the posts late by, and what the queue is made to stand.
LATE, STANDS, SHY = 0.007, 0.010, 100 / 32768
# In posts of 20 ms every third one comes this late instead and the others on time: by the model one word in seven has a
# hole at 60 then, if the first post has to wait for the second one and no silence goes before it.
THIRD = 0.009
# So 1 ms more would leave such a word unjudged. By the model no word of 9,000 breaks at 60 or 25 up to 12.5 ms.
STANDS_THIRD = 0.012
# The queue reads up to 0.5 per cent faster or slower, and the first samples rise from zero.
EVEN = 12
# Studio's TALK_MIC_WAIT and the daemon's TALK_LEASE_MS, and what this process may stand still within a word, all in s.
HELD, UNANSWERED, STILL = 0.120, 2.0, 0.030
DAEMON, SCRIPT = "the daemon did not answer", "this script was late"


class Pulse(threading.Thread):
    """Knows when this process stood still: then its own 10 ms took longer, whatever the daemon did."""
    def __init__(self):
        super().__init__(daemon=True)
        self.on, self.beat, self.stops, self.guards = True, time.monotonic(), [], []

    def run(self):
        while self.on:
            time.sleep(0.01)
            now = time.monotonic()
            if now - self.beat > 0.015:
                self.stops.append((self.beat, now))
            self.beat = now
            for guard in self.guards:
                guard(now)

    def still(self, since, until):
        """How long this process stood still between two moments, the pause included that this thread has not seen yet."""
        now = time.monotonic()
        return sum(max(0, min(b, until) - max(a, since) - 0.01) for a, b in self.stops + [(self.beat, now)])


class Poster(Operator):
    """A client whose posts have `size` frames and come up to LATE s after they were made, each for itself, but those
    of 20 ms as THIRD says. With a key down the tone is there from the first post on."""
    size, dice, down = 960, random.Random(7), False

    def __init__(self, studio, pulse):
        self.first_of, self.lates, self.loud, self.refused = {}, {}, {}, []
        # Which words are not judged and why, the frames that were left out by cause, and the questions without an answer.
        self.spoilt, self.left, self.open, self.pulse = {}, {DAEMON: 0, SCRIPT: 0}, {}, pulse
        super().__init__(studio)
        pulse.guards.append(self.guard)

    def guard(self, now):
        """A session that goes on beating may still never answer. Time in which this process stood still does not count."""
        for asked in list(self.open.values()):
            if self.on and not self.why and now - asked - self.pulse.still(asked, now) > UNANSWERED:
                self.why = "the daemon left a question open for %.0f s" % UNANSWERED
                self.s.shutdown(socket.SHUT_RDWR)

    def ask(self, action):
        me = threading.get_ident()
        self.open[me] = time.monotonic()
        try:
            return super().ask(action)
        except (Failed, OSError, ValueError) as e:
            now = time.monotonic()
            stood = self.pulse.still(self.open[me] - UNANSWERED, now)
            raise Failed((self.why or str(e) or repr(e)) + (" (this script itself stood still for %.1f s)" % stood if stood > 1 else ""))
        finally:
            del self.open[me]

    def run(self):
        began = time.monotonic()
        try:
            while self.on:
                # No word begins at the same place of a tick as the one before. The client says that it left a gap.
                begin = time.monotonic() + self.dice.randrange(960) / 48000
                self.frame = max(self.frame, int((begin - began) * 48000))
                made, key, size, free, blame = 0, self.key, self.size, 0, SCRIPT
                while self.on and key == self.key and size == self.size:
                    made += size
                    due = begin + made / 48000
                    lag = self.dice.random() * LATE
                    if size == SIZES[0]:
                        lag = 0 if made // size % 3 else THIRD
                    time.sleep(max(0, due + lag - time.monotonic()))
                    late = time.monotonic() - due
                    whose = blame if free > due + lag else SCRIPT
                    if late - lag > HELD:
                        self.left[whose] += int((late - lag) * 48000)
                        self.spoilt.setdefault(key, whose)
                        break
                    if key != self.key:
                        break
                    down = self.down
                    level = 0.25 if down else 0.0
                    pcm = b"".join(struct.pack("<h", int(32767 * level * math.sin(2 * math.pi * OPERATOR * (self.frame + i) / 48000))) for i in range(size))
                    if down:
                        # From the microphone, whatever becomes of this post.
                        self.first_of.setdefault(key, time.time() - (time.monotonic() - due) - size / 48000)
                        self.lates.setdefault(key, []).append((late, whose))
                    asked = time.monotonic()
                    got = self.ask({"Exchange": {"lease": self.lease, "key": key, "sound": {"first_frame": self.frame, "pcm": base64.urlsafe_b64encode(pcm).decode().rstrip("=")}}})
                    self.frame += size
                    # The next post waits for this answer. Whose time was it?
                    free = time.monotonic()
                    stood = self.pulse.still(asked, free)
                    blame = DAEMON if free - asked - stood > stood else SCRIPT
                    why = got["Sound"]["0"]["dropped"]
                    if why and why != "Key" and why != "Off":
                        # Studio's own sound is refused too if it comes that late.
                        if free - due > HELD:
                            self.spoilt.setdefault(key, blame)
                        else:
                            self.refused.append(why)
                    if not why and down:
                        self.loud[key] = self.loud.get(key, 0) + size
        except (Failed, OSError, ValueError, KeyError) as e:
            if self.on:
                self.why = self.why or repr(e)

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
    pulse = Pulse()
    pulse.start()
    held.append(lambda: setattr(pulse, "on", False))
    desk = Poster(studio, pulse)
    desk.start()
    held.append(lambda: setattr(desk, "on", False))
    wait("the listener gets packets", 10, lambda: len(listener.packets) > 50, 0.05)
    show = ("show.late", "show.skipped", "show.work_p95", "show.budget")
    before = daemon_says(studio, *show)
    bad, starts, dice = [], {}, random.Random(11)
    for size in SIZES:
        desk.size = size
        broken = judged = 0
        spoilt = {DAEMON: 0, SCRIPT: 0}
        waits, longest, parts, first, counted = [], 0.0, [], "", daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        for n in range(WORDS + 1):
            at, since = len(listener.packets), time.monotonic()
            key = desk.word(1.2 + dice.random() * 0.1)
            if desk.why or listener.why or desk.refused:
                raise Failed("the client or the listener broke off: %s %s %s" % (desk.why, listener.why, desk.refused[:3]))
            lates = desk.lates.get(key, [(0, SCRIPT)])
            worst = max(lates)
            cause = desk.spoilt.get(key) or (worst[1] if worst[0] - lates[0][0] > (STANDS_THIRD if size == SIZES[0] else STANDS) else None)
            # The listener asks from this process too.
            if not cause and any(b > since and b - a > STILL for a, b in pulse.stops):
                cause = SCRIPT
            if cause:
                if n == 0:
                    first = "not judged because %s" % cause
                else:
                    spoilt[cause] += 1
                continue
            now, gaps, length = holes(listener.packets[at:])
            if now is None or key not in desk.loud:
                raise Failed("word %d in posts of %d ms is not heard at all" % (n, size // 48))
            lacks = desk.loud[key] / 48 - length
            # The first word of a size sizes the queue. It has to be whole like the others, and is told apart from them.
            if n == 0:
                first = "with a hole of %.1f ms" % max(gaps) if gaps else "%.0f ms short" % lacks if abs(lacks) > EVEN else "whole"
                if first != "whole":
                    bad.append("the first word in posts of %d ms is %s" % (size // 48, first))
                continue
            judged += 1
            broken += bool(gaps)
            longest = max([longest] + gaps)
            waits.append((now - desk.first_of[key]) * 1000)
            if abs(lacks) > EVEN:
                parts.append(lacks)
        told = daemon_says(studio, "sound.talk_underruns").get("sound.talk_underruns")
        starts[size] = statistics.median(waits) if waits else 0
        print("  %d fps, posts of %d ms: %d of %d words with a hole (longest %.1f ms), %d not as long as they were said (%.0f ms at most), heard after %.0f ms (median, %.0f to %.0f), the first word %s, the daemon counts %s, words not judged: %s"
              % (FPS, size // 48, broken, judged, longest, len(parts), max(map(abs, parts), default=0), starts[size], min(waits, default=0), max(waits, default=0),
                 first, "nothing" if told is None else told - (counted or 0), " and ".join("%d because %s" % (many, why) for why, many in spoilt.items())), flush=True)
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
    print("  sound left out by this sender: " + ", ".join("%.0f ms because %s" % (many / 48, why) for why, many in desk.left.items())
          + "; this script stood still for %.0f ms at most" % max((1000 * (b - a) - 10 for a, b in pulse.stops), default=0), flush=True)
    # The daemon keeps 200 ms for a listener. One who stood still for half of that may lose packets by his own fault.
    own = time.time() - time.monotonic()
    jumps = [(a[0] - own, b[0] - own) for a, b in zip(listener.packets, listener.packets[1:]) if b[1] - a[1] != 960]
    skips = sum(pulse.still(a, b) < 0.1 for a, b in jumps)
    if skips:
        bad.append("the channel's position jumps %d times" % skips)
    if len(jumps) > skips:
        print("  the listener lost packets %d times because %s" % (len(jumps) - skips, SCRIPT), flush=True)
    elif listener.lost:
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
