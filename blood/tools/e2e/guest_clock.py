"""See guest_clock.sh. Each guest says a tone that is loud for half a second and half as loud for the next, by their own
clock. Sound that ran out is a silence inside it, sound that was left out makes one half second too short. The packets
of an intercom channel are numbered and in the show's time, so both are measured in samples and not by this computer.
At the end each says a steady tone and leaves right after a post of 60 ms was taken. The recording of Program then has as
much less than was sent as waited in the show, or all of it if that was played after the guest had gone."""
import statistics
from intercom_daemon import *
from program_film import whole_film

FPS, SECONDS = int(os.environ["FM_RTC_FPS"]), int(os.environ.get("FM_SECONDS", "170"))
PIECE, HALF, SLICE, HZ = 2880, 24000, 240, 1000
# How late a post may be, by this client's own fault, before what follows it is not judged. The show holds twice that.
SHY = 0.060
# The least that has to be missing of a guest who left, in ms: a slow one has the least waiting, 60 by the model.
WAITED = 40
# What waited goes in one post, as the page's does: 360 ms at most, and older sound is left out. The daemon takes no more
# than four posts in 100 ms.
MOST = 6
READY = {"camera": "Ready", "microphone": "Ready", "speaker": "Ready", "audio_on": True, "video_on": False,
         "round_trip_ms": 40, "echo_loss_db10": None, "jitter_ms": 7, "loss_permille": 0, "send_kbps": 900, "receive_kbps": 800}
SECOND = b"".join(struct.pack("<h", int(32767 * (0.25 if i < HALF else 0.125) * math.sin(2 * math.pi * HZ * i / 48000))) for i in range(48000)) * 2
STEADY, QUIET = SECOND[:PIECE * 2], bytes(PIECE * 2)


class Stage(Crew):
    def shape(self, p):
        super().shape(p)
        # These guests are on Program, whatever picture it has.
        for strip in p["input_audio_strips"]:
            if strip["input"]["value"] in self.inputs:
                strip["state"].update(follow_video=False, muted=False)
                strip["state"]["sends"]["master"] = True


class Door(Operator):
    """The control session of an operator who is quicker than a program that has to start first."""
    def take(self, got):
        """The reading thread of the session brings the lobby's answers too."""
        answer = deep_row(got, "GuestLobby")
        if not answer:
            return super().take(got)
        with self.news:
            self.answers[answer["request_id"]] = answer["reply"]
            self.news.notify_all()

    def lobby(self, action):
        with self.news:
            self.n += 1
            name = "door-%d" % self.n
        self.say({"GuestLobby": {"0": {"request_id": name, "action": action}}})
        with self.news:
            self.news.wait_for(lambda: name in self.answers or self.ended, 10)
            if name not in self.answers:
                raise Failed(self.ended or "no answer of the lobby in 10 s to %s" % str(action)[:200])
            reply = self.answers.pop(name)
        if "Refused" in reply:
            raise Failed("the lobby refuses: %s" % reply)
        return reply

    def remove(self, guest):
        lobby = deep(self.lobby({"Status": {"after": 0}}), "lobby")
        return lambda: self.lobby({"Run": {"lobby": lobby, "command": {"Remove": {"guest": int(guest)}}}})


class Caller:
    """A guest without a browser: the page's own requests, 60 ms of sound at a time."""
    def __init__(self, studio, name, ppm):
        self.studio, self.name, self.speed, self.on, self.why = studio, name, 1 + ppm / 1e6, True, None
        self.seat, self.term, self.lates, self.sent = None, 0, [], 0
        self.left, self.waited, self.posts = 0, 0, 0
        self.says, self.steady, self.taken, self.leaving, self.denied = "clock", 0, threading.Event(), False, 0
        got = self.post("claim", {"code": studio.invite(name), "name": name, "key": secrets.token_hex(32)})
        if "token" not in got:
            raise Failed("%s was not let in: %s" % (name, got))
        self.seat, self.id = got["token"], got["guest"]
        self.epoch = self.post("link", {})["epoch"]
        self.act({"Report": {"report": READY}})
        threading.Thread(target=self.guard, args=(self.stay,), daemon=True).start()

    def ask(self, link, path, body, kind, head={}):
        head = dict(head, **{"Content-Type": kind, "Origin": "https://127.0.0.1:%d" % self.studio.web})
        if self.seat:
            head["Authorization"] = "Bearer " + self.seat
        link.request("POST", "/v1/guest/" + path, body, head)
        answer = link.getresponse()
        return answer.status, answer.read()

    def post(self, path, body):
        link = http_link(self.studio)
        try:
            return json.loads(self.ask(link, path, json.dumps(body), "application/json")[1])
        finally:
            link.close()

    def act(self, what):
        return self.post("act", {"epoch": self.epoch, "act": what})

    def guard(self, work):
        try:
            work()
        except Exception as e:
            self.why = self.why or repr(e)

    def stay(self):
        while self.on:
            got = self.post("poll", {"epoch": self.epoch, "after": 0, "signals_after": 0})
            if "refusal" in got:
                if self.leaving:
                    return
                raise Failed("the lobby says %s" % got["refusal"])
            self.act({"Pong": {"probe": got["probe"]}})
            time.sleep(0.7)

    def enter(self, number):
        s = self.studio
        s.cli("guest", "admit", self.id, "mic,chat")
        got = self.act("Ticket")
        if "Ticket" not in got:
            raise Failed("%s gets no ticket: %s" % (self.name, got))
        got = self.post("media/open", {"ticket": got["Ticket"]["ticket"]["token"]})
        if "token" not in got:
            raise Failed("%s gets no media: %s" % (self.name, got))
        self.key = got["token"]
        threading.Thread(target=self.guard, args=(self.talk,), daemon=True).start()
        slot = s.person(self.id)["slot"]
        wait("%s has a line" % self.name, 10, lambda: self.line(slot) is not None, 0.2)
        s.cli("talk", "bind", slot, number, "--guest", self.id)
        self.slot = slot

    def line(self, slot):
        rows = json.loads(self.studio.cli("talk", "--json"))["lines"]
        return next((row for row in rows if row["guest"]["slot"] == slot), None)

    def talk(self):
        link, self.begin = http_link(self.studio), time.monotonic()
        self.wall = time.time() - self.begin
        free = 0
        while self.on:
            due = self.begin + (self.sent + 1) * PIECE / 48000 / self.speed
            time.sleep(max(0, due - time.monotonic()))
            late = time.monotonic() - due
            if late > SHY:
                self.lates.append((time.time(), late))
                # A post waits for the answer to the one before.
                self.waited += free > due
            waits = 1 + int(late * 48000 * self.speed / PIECE)
            # What is said goes on in time, whatever part of it is sent.
            gone = max(0, waits - MOST)
            self.sent += gone
            self.left += gone
            says, count, piece = self.says, waits - gone, b""
            for _ in range(count):
                at = self.sent * PIECE % 48000 * 2
                piece += SECOND[at:at + PIECE * 2] if says == "clock" else STEADY if says == "steady" else QUIET
                self.sent += 1
            self.posts += 1
            status, body = self.ask(link, "media/sound", struct.pack("<BBHI", 1, 0, self.term, self.posts) + piece,
                                    "application/octet-stream", {"X-FreeMix-Media": self.key})
            free = time.monotonic()
            if status != 200:
                # A guest who left goes on asking, as a page may that does not know it yet.
                if self.leaving:
                    self.denied += 1
                    continue
                raise Failed("a post is refused: %d %s" % (status, body[:120]))
            self.term = struct.unpack_from("<H", body, 2)[0]
            if says == "steady":
                self.steady += count
                self.taken.set()

    def close(self):
        link = http_link(self.studio)
        link.connect()
        return lambda: self.ask(link, "media/close", b"", "application/json", {"X-FreeMix-Media": self.key})

    def leave(self, how):
        """Speaks for 1.2 s and goes right after a post. How many ms were taken before, and how long that took."""
        self.says, left = "steady", self.left
        wait("%s speaks" % self.name, 10, lambda: self.steady >= 20, 0.01)
        self.leaving = True
        self.taken.clear()
        if not self.taken.wait(2):
            raise Failed("%s cannot speak any more: %s" % (self.name, self.why))
        if self.left != left:
            raise Failed("%s left sound out by being late, so nothing is proved about leaving" % self.name)
        sent, asked = self.steady, time.monotonic()
        how()
        return sent * PIECE / 48, (time.monotonic() - asked) * 1000


def judge(name, caller, listener, start):
    """Silences, half seconds of a wrong length, and how long sound was on its way."""
    rows = [(now, p) for now, _, p in list(listener.packets) if now >= start]
    levels, times = [], []
    for now, p in rows:
        for i in range(0, 960, SLICE):
            levels.append(math.sqrt(sum(v * v for v in p[i:i + SLICE]) / SLICE) / 32768)
            times.append(now - 0.02 + i / 48000)
    full = sorted(levels)[len(levels) * 3 // 4]
    if full < 0.02:
        raise Failed("%s is not heard" % name)
    faults, edges, quiet, state = [], [], 0, None
    for n, level in enumerate(levels):
        if level < full * 0.15:
            quiet += 1
            continue
        if quiet:
            faults.append((times[n], "%d ms of silence" % (quiet * 5)))
        quiet = 0
        now = level > full * 0.75
        # A new level counts once it holds for 20 ms.
        if state is None:
            state = now
        elif now != state and n + 4 <= len(levels) and all((v > full * 0.75) == now for v in levels[n:n + 4]):
            state = now
            edges.append(n)
    if quiet:
        faults.append((times[-1], "%d ms of silence at the end" % (quiet * 5)))
    usual = HALF / caller.speed / SLICE
    for a, b in zip(edges, edges[1:]):
        if abs(b - a - usual) > 5:
            faults.append((times[b], "half a second is %d ms long" % ((b - a) * 5)))
    if len(edges) < SECONDS:
        raise Failed("only %d changes of %s are heard in %d s" % (len(edges), name, SECONDS))
    half = 0.5 / caller.speed
    waits = [(times[e] - caller.wall - caller.begin) % half * 1000 for e in edges]
    judged = [f for f in faults if not any(f[0] - 1.5 < now <= f[0] for now, _ in caller.lates)]
    told = (caller.line(caller.slot) or {}).get("voice_underruns")
    print("  %d fps, %s: %d faults in %.0f s, %d more not judged because a post was late (%d late posts, %.0f ms at most, %d of them waited for the daemon's answer; %d ms of sound left out)"
          % (FPS, name, len(judged), len(rows) / 50, len(faults) - len(judged), len(caller.lates), max([l for _, l in caller.lates], default=0) * 1000, caller.waited, caller.left * PIECE / 48))
    for at, what in judged[:6]:
        print("    after %.1f s: %s" % (at - start, what))
    print("    microphone to listener %.0f ms at the start, %.0f at the end, %.0f to %.0f between; %s"
          % (statistics.median(waits[:10]), statistics.median(waits[-10:]), min(waits), max(waits), "this daemon has no count of ticks without enough sound" if told is None else "the daemon counts %d ticks without enough sound" % told), flush=True)
    out = []
    if judged:
        out.append("%s has %d faults" % (name, len(judged)))
    # A fast guest is cut once or twice in all this time, so none of its faults may be put down to this client.
    if len(faults) - len(judged) > (0 if caller.speed > 1 else 3):
        out.append("%s could not be judged: posts were late" % name)
    if listener.lost:
        out.append("the listener of %s lost %d packets" % (name, listener.lost))
    return out


def words(path):
    """Every stretch of sound in Program: where it begins, how long it is and how much silence is in it, in ms."""
    sound, out, last = track(path, 0), [], -1000
    for n in range(len(sound) // SLICE):
        if math.sqrt(sum(v * v for v in sound[n * SLICE:(n + 1) * SLICE]) / SLICE) < 0.02:
            continue
        if n - last > 100:
            out.append([n, n, 0])
        else:
            out[-1][2] += n - last - 1
        out[-1][1] = last = n
    return [(a * 5, (b - a + 1) * 5, hole * 5) for a, b, hole in out]


def consent(studio, people):
    """A connection that ends, and a guest who is removed. Nothing that waited may be on Program after it."""
    (_, slow, _), (_, fast, _) = people
    door = Door(studio)
    slow.says = fast.says = "quiet"
    time.sleep(1)
    studio.cli("record", "start", "--wait")
    time.sleep(1)
    left = []
    for name, caller, how in (("whose connection ended", slow, slow.close()), ("who was removed", fast, door.remove(fast.id))):
        left.append((name, caller) + caller.leave(how))
        time.sleep(1.5)
        caller.on = False
    studio.cli("record", "stop", "--wait")
    time.sleep(1)
    heard, bad = words(whole_film(studio.record)), []
    if len(heard) != 2:
        return ["Program has %d stretches of sound instead of 2: %s" % (len(heard), heard[:6])]
    for (name, caller, sent, took), (_, length, hole) in zip(left, heard):
        missing = sent - length
        print("  the guest %s: %.0f ms were sent before, Program has %.0f, so %.0f were dropped; the daemon answered after %.0f ms and refused %d posts since"
              % (name, sent, length, missing, took, caller.denied), flush=True)
        if hole:
            bad.append("%d ms of silence are in the last words of the guest %s" % (hole, name))
        if took > 40:
            bad.append("the daemon took %.0f ms to answer about the guest %s, so nothing is proved" % (took, name))
        elif missing < WAITED:
            bad.append("what waited of the guest %s was played after that" % name)
        elif missing > 400:
            bad.append("%.0f ms of the guest %s are missing" % (missing, name))
        if not caller.denied:
            bad.append("the guest %s may still send sound" % name)
    return bad


def clocks(held):
    studio = Stage("clocks", [5, 6], extra=[])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    people = []
    for channel, (name, ppm, number) in enumerate((("a slow guest", -2000, 5), ("a fast guest", 2000, 6)), 1):
        studio.cli("intercom", "set", channel, "name=Line%d" % channel, "page=on")
        studio.cli("intercom", "hear", channel, number)
        caller = Caller(studio, name, ppm)
        held.append(lambda c=caller: setattr(c, "on", False))
        caller.enter(number)
        studio.cli("intercom", "talk", channel, number)
        listener = Listener(studio, channel)
        listener.start()
        held.append(lambda l=listener: setattr(l, "on", False))
        people.append((name, caller, listener))
    for name, _, listener in people:
        wait("%s is heard" % name, 15, lambda: len(listener.packets) > 50 and listener.level(HZ) > 0.02, 0.1)
    time.sleep(2)
    start = time.time()
    while time.time() < start + SECONDS:
        time.sleep(1)
        for name, caller, listener in people:
            if caller.why or listener.why:
                raise Failed("%s or the listener broke off: %s %s" % (name, caller.why, listener.why))
    bad = [b for name, caller, listener in people for b in judge(name, caller, listener, start)]
    show = [line.split() for line in studio.cli("stats").splitlines()]
    print("  the daemon's show: " + ", ".join("%s %s" % (r[0], r[1]) for r in show if len(r) > 1 and r[0] in ("show.late", "show.skipped", "show.work_p95", "show.budget")), flush=True)
    bad += consent(studio, people)
    if bad:
        raise Failed("; ".join(bad))


held = []
try:
    clocks(held)
    print("PASS guest clocks at %d fps" % FPS, flush=True)
except (Failed, OSError, subprocess.SubprocessError, ValueError, KeyError) as e:
    print("FAIL %s" % str(e)[:2000], flush=True)
    sys.exit(1)
finally:
    for close in reversed(held):
        try:
            close()
        except Exception as e:
            print("  NOTE closing: %r" % e, flush=True)
