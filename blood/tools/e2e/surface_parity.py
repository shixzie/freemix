"""The run behind surface_parity.sh.

Three numbered movies run side by side, so a picture that is repeated or left out at a cut shows in its number, and one that
is mixed shows in the grey of its lower part. What stands in the recording is held against the list of what was ordered.

Which surface has what: all five cut and fade. The T-bar of the main mix has no agent method (mixes.tbar* takes mixes 2 to 16),
no route of its own below /api/switch and no step in a saved shortcut, which is all that OSC can fire. It is moved from a
console key (vMix's SetFader), `freemix-cli remote mix tbar-*`, vMix over TCP and vMix's functions over HTTP."""
import re, statistics, sys, time, urllib.parse

sys.path.insert(0, "tools/e2e")
from schedule_media import W
from switcher_kit import WORK, Daemon, Refused, Session, Unknown, check, code, luma, must, new_show, note, run

FPS, LENGTH, ROUNDS, FADE = 15, 4000, 20, 15
MARK = {1: 8, 2: 30, 3: 52}         # input: the number its pictures carry
CLIP = WORK + "/program.mp4"
DOORS = ["key", "agent", "HTTP", "vMix", "OSC"]


class Desk:
    def __init__(self, d):
        self.d, self.plan, self.took, self.requests = d, [], [], 0
        self.watcher = Session(d.control)
        self.at = (1, 2)

    # ---- what the surfaces say
    def reads(self):
        d = self.d
        http, show = d.status(), d.agent("show.get", key="viewer")
        tally = d.tally()
        lit = [n for n in range(1, len(tally) + 1) if tally[n - 1] == "1"], [n for n in range(1, len(tally) + 1) if tally[n - 1] == "2"]
        return {"HTTP /api/status": (http["realized_program"], http["realized_preview"]), "agent show.get": (int(show["program"]), int(show["preview"])),
                "vMix document": d.vmix_state(), "vMix tally": (lit[0][0], lit[1][0]) if [len(x) for x in lit] == [1, 1] else (lit[0], lit[1]),
                "control session": self.watcher.buses()}

    def agree(self, what, want, old, since):
        """Every surface comes to say `want`, and says nothing but `old` before that."""
        end = time.monotonic() + 15
        while True:
            seen = self.reads()
            strange = {k: v for k, v in seen.items() if v != want and v != old and not (k == "vMix tally" and isinstance(v[0], list))}
            must(what + ": no surface says anything else", not strange, "%s; from %s to %s" % (strange, old, want))
            if all(v == want for v in seen.values()):
                break
            must(what + ": all surfaces agree", time.monotonic() < end, "wanted %s: %s" % (want, seen))
        self.took.append(time.monotonic() - since)
        self.at = want

    def settle(self, frames=4):
        """Some pictures of the show pass, so that each state is in the recording."""
        until, end = self.d.status()["frame"] + frames, time.monotonic() + 30
        while self.d.status()["frame"] < until:
            must("the show's clock runs", time.monotonic() < end)
            time.sleep(0.02)

    # ---- the doors
    def osc(self, name, moved):
        """UDP has no answer. The same request may be sent again: the daemon fires it once."""
        self.requests += 1
        revision, end = self.d.status()["revision"], time.monotonic() + 15
        while True:
            self.d.osc_send(name, revision, "parity-%d" % self.requests)
            pause = time.monotonic() + 1.0
            while time.monotonic() < pause:
                if moved():
                    return
                time.sleep(0.03)
            must("an OSC shortcut is fired", time.monotonic() < end, self.d.tail())
            self.d.asked_again("OSC")

    def once(self, door, order, moved):
        """A door without a key for a repeat: if nobody knows what became of the order, the show itself says."""
        for _ in range(5):
            try:
                return order()
            except Unknown:
                self.d.asked_again(door)
                pause = time.monotonic() + 2
                while time.monotonic() < pause:
                    if moved():
                        return None
                    time.sleep(0.05)
        must("%s reaches the show" % door, False)

    def order(self, door, what):
        """`cut` or `fade` through one door."""
        d, before = self.d, self.d.status()
        def moved():
            now = d.status()
            return (now["desired_program"], now["transition_duration_frames"]) != (before["desired_program"], before["transition_duration_frames"])
        ms = FADE * 1000 // FPS
        if door == "key":
            self.once(door, lambda: d.press("F1" if what == "cut" else "F2"), moved)
        elif door == "agent":
            d.order("switcher.cut", "switch", "operator") if what == "cut" else d.order("switcher.transition", "switch", "operator", effect="fade", frames=FADE)
        elif door == "HTTP":
            d.post("/api/switch/cut") if what == "cut" else d.post("/api/switch/transition", kind="fade", duration_ms=ms)
        elif door == "vMix":
            self.once(door, lambda: d.function("Cut") if what == "cut" else d.function("Fade", Duration=ms), moved)
        else:
            self.osc(what, moved)

    def cut(self, door):
        (a, b), since = self.at, time.monotonic()
        self.order(door, "cut")
        self.agree("cut by " + door, (b, a), (a, b), since)
        self.plan.append(("cut", door, a, b))
        self.settle()

    def fade(self, door):
        (a, b), since = self.at, time.monotonic()
        self.order(door, "fade")
        self.agree("fade by " + door, (b, a), (a, b), since)
        self.plan.append(("fade", door, a, b))
        self.settle()

    def choose(self, door, number):
        """The Preview selection. A shortcut of the show has none, so OSC does without."""
        a, b = self.at
        {"key": lambda: self.once(door, lambda: self.d.press("P " + str(number)), lambda: self.d.status()["desired_preview"] == number),
         "agent": lambda: self.d.order("switcher.preview", "switch", "operator", input=str(number)),
         "HTTP": lambda: self.d.post("/api/switch/preview", input=number),
         "vMix": lambda: self.once(door, lambda: self.d.function("PreviewInput", Input=number), lambda: self.d.status()["desired_preview"] == number)}[door]()
        self.agree("Preview by " + door, (a, number), (a, b), time.monotonic())

    # ---- the T-bar
    def bar_to(self, door, share):
        """Moves the bar to `share` of its way: 0 lets it go, 1 takes the picture to Program."""
        fader, d = round(255 * share), self.d
        if door == "key":
            d.press({0: "F9", 64: "F5", 128: "F6", 191: "F7", 255: "F8"}[fader])
        elif door == "vMix":
            d.function("SetFader", Value=fader)
        elif door == "vMix over HTTP":
            code, said = d.http("GET", "/api?" + urllib.parse.urlencode({"Function": "SetFader", "Value": fader}))
            if code != 200:
                raise Refused("%d %s" % (code, said[:200]))
        else:
            word = {0: ["tbar-cancel", "1"], 255: ["tbar-commit", "1"]}.get(fader, ["tbar-position", "1", str(fader * 10000 // 255)])
            if not d.agent("show.get", key="viewer")["manual"]:
                d.remote("mix", "tbar-start", "1", "fade", key="operator")
            d.remote("mix", *word, key="operator")

    def held(self, what):
        """While the bar is between its ends every surface still names the old buses, and the tally has both on air."""
        end = time.monotonic() + 10
        while True:
            show, tally = self.d.agent("show.get", key="viewer"), self.d.tally()
            seen = self.reads()
            seen.pop("vMix tally")
            lit = {n + 1 for n in range(len(tally)) if tally[n] == "1"}
            if show["manual"] and lit == set(self.at) and all(v == self.at for v in seen.values()):
                return
            must(what + ": every surface knows of the held bar", time.monotonic() < end, "%s tally %s manual %s" % (seen, tally, show["manual"]))

    def bar(self, doors, shares):
        """One move of the bar, each step through the next of `doors`. It ends at 1 (taken) or 0 (let go)."""
        (a, b), name = self.at, "T-bar by " + ", then ".join(dict.fromkeys(doors))
        for n, share in enumerate(shares):
            door, since = doors[n % len(doors)], time.monotonic()
            for _ in range(5):
                try:
                    self.bar_to(door, share)
                    break
                except Unknown:
                    # The same position twice is the same picture. An end that was taken is seen in the state.
                    self.d.asked_again(door)
                    if share in (0, 1) and not self.d.agent("show.get", key="viewer")["manual"]:
                        break
            if share in (0, 1):
                self.agree(name, (b, a) if share else (a, b), (a, b), since)
            else:
                self.held(name)
            self.settle(6)
        self.plan.append(("bar", name, a, b, shares))

    def busy(self):
        """While a long fade runs, a cut from any surface is refused and the fade goes on."""
        a, b = self.at
        self.d.post("/api/switch/transition", kind="fade", duration_ms=8000)
        refused = {}
        for door in DOORS:
            before = self.d.status()
            if door == "OSC":
                self.requests += 1
                self.d.osc_send("cut", before["revision"], "parity-%d" % self.requests)
                time.sleep(0.4)
                refused[door] = self.d.status()["revision"] == before["revision"]
                continue
            try:
                self.order(door, "cut")
                refused[door] = False
            except Refused as why:
                refused[door] = "409" in str(why) or "transition_in_progress" in str(why)
            must("the long fade still runs", 0 < self.d.status()["transition_elapsed_frames"] < 8 * FPS, "it ended before every surface had its turn")
        check("a cut during a running fade is refused by every surface alike", all(refused.values()), refused)
        self.agree("the long fade", (b, a), (a, b), time.monotonic())
        self.plan.append(("fade", "HTTP", a, b, 8 * FPS))
        self.settle()


# ------------------------------------------------------------------ the judge

def pictures(path):
    """(mark or None, number, grey of the lower part) of every recorded picture."""
    out = []
    for raw in luma(path):
        body = b"".join(raw[y * W + 200:y * W + 310] for y in range(40, 160, 8))
        out.append((*(code(raw) or (None, 0)), sum(body) / len(body)))
    return out


def judge(plan, seen):
    number = {mark: n for n, mark in MARK.items()}
    # As the encoder got it: the movie is full-range grey, the recording has 16 for black and 235 for white.
    grey = {n: 16 + (64 + 3 * mark) * 219 / 255 for n, mark in MARK.items()}
    # A picture is of one input only if it has the input's code and its plain grey.
    whole = [number.get(mark) if mark in number and abs(level - grey[number[mark]]) < 2 * 219 / 255 else None for mark, _, level in seen]
    lag = {}
    for n in MARK:
        every = [i - seen[i][1] for i in range(len(seen)) if whole[i] == n]
        must("input %d is in the recording" % n, every)
        lag[n] = statistics.mode(every)
        note("input %d: %d whole pictures, %d of them off its step" % (n, len(every), sum(x != lag[n] for x in every)))
    at = whole.index(1)
    wrong, cuts, fades, bars = [], 0, {}, 0
    for step in plan:
        kind, door, a, b = step[:4]
        while at < len(seen) and whole[at] == a:
            at += 1
        last, gap = at - 1, []
        while at < len(seen) and whole[at] is None:
            gap.append((seen[at][2] - grey[a]) / (grey[b] - grey[a]))
            at += 1
        ends = a if kind == "bar" and step[4][-1] == 0 else b
        name = "%s by %s, recorded picture %d" % (kind, door, last)
        if at >= len(seen) or whole[at] != ends:
            wrong.append("%s: %s follows, not input %d" % (name, seen[at] if at < len(seen) else "nothing", ends))
            break
        if kind == "cut":
            step_a, step_b = last - seen[last][1] - lag[a], at - seen[at][1] - lag[b]
            if gap or step_a or step_b:
                wrong.append("%s: %d mixed pictures; the last one before is %+d and the first one after %+d off its step" % (name, len(gap), -step_a, -step_b))
            else:
                cuts += 1
        elif kind == "fade":
            long = step[4] if len(step) > 4 else FADE
            # A share below 0.03 passes for a whole picture: that hides a few at both ends of a long fade, none of a short one.
            hidden = int(0.03 * long)
            off = min(max((abs(v - (i + k) / long) for i, v in enumerate(gap)), default=1) for k in range(1, hidden + 2))
            if not long - 1 - 2 * hidden <= len(gap) <= long - 1 or off > 0.03:
                wrong.append("%s: %d mixed pictures of %d, at most %.3f off the line: %s" % (name, len(gap), long - 1, off, " ".join("%.2f" % v for v in gap)))
            else:
                fades[door] = fades.get(door, 0) + 1
        else:
            stops = [v for i, v in enumerate(gap) if i == 0 or abs(v - gap[i - 1]) > 0.02]
            want = [s for s in step[4] if 0 < s < 1]
            if len(stops) != len(want) or any(abs(x - y) > 0.03 for x, y in zip(stops, want)):
                wrong.append("%s: the bar stood at %s, not %s" % (name, ["%.3f" % s for s in stops], want))
            else:
                bars += 1
    if not wrong and any(w != ends for w in whole[at:]):
        wrong.append("after the last order something else is on Program")
    return wrong, cuts, fades, bars


def main():
    bundle = new_show("parity", FPS, [(n, "Camera %d" % n, mark, LENGTH, 0) for n, mark in MARK.items()], 1, 2)
    d = Daemon(bundle, "--record-program", CLIP, "--record-on-start")
    for words in (["F1", "cut"], ["F2", "auto %d" % FADE], *(["P %d" % n, "preview %d" % n] for n in MARK),
                  *([key, "vmix SetFader Value=%d" % value] for key, value in (("F5", 64), ("F6", 128), ("F7", 191), ("F8", 255), ("F9", 0)))):
        r = d.keymap("set", *words)
        must("the console takes the key " + words[0], r.returncode == 0, r.stderr)
    d.remote("shortcut", "add", "1", "Cut", "osc=cut", "do", "cut")
    d.remote("shortcut", "add", "2", "Fade", "osc=fade", "do", "fade:preview:%d" % FADE)
    desk = Desk(d)
    desk.settle(FPS)
    desk.agree("the start", (1, 2), (1, 2), time.monotonic())

    for n in range(ROUNDS):
        chooser = DOORS[n % 4]
        a, b = desk.at
        desk.choose(chooser, 6 - a - b)
        for door in DOORS[n % 5:] + DOORS[:n % 5]:
            desk.cut(door)
    took = sorted(desk.took)
    check("%d cuts, %d from each of %s: after each, five surfaces name the same Program and Preview" % (ROUNDS * 5, ROUNDS, ", ".join(DOORS)), sum(p[0] == "cut" for p in desk.plan) == 100)
    note("from the order until all five had been read and agreed: median %.0f ms, worst %.0f ms (with the start of a program for each read)" % (1000 * statistics.median(took), 1000 * took[-1]))

    for door in DOORS:
        desk.fade(door)
    check("a fade of %d frames from each surface ends in the same state everywhere" % FADE, True)
    bars = ["key", "remote CLI", "vMix", "vMix over HTTP"]
    for door in bars:
        desk.bar([door], [0.25, 0.5, 0.75, 1])
    desk.bar(bars, [0.25, 0.5, 0.75, 1])
    desk.bar(bars[::-1], [0.25, 0.5, 0.25, 0])
    check("the T-bar from each of %s, and one move shared by all four: every surface follows" % ", ".join(bars), True)
    lacking = {}
    for name, order in (("agent", lambda: d.order("mixes.tbarStart", "switch", "operator", mix=1, effect="fade")), ("HTTP", lambda: d.post("/api/switch/tbar", position=5000))):
        try:
            order()
        except Refused as why:
            lacking[name] = (re.search(r'"code":"\w+"|: \d\d\d', str(why)) or [str(why)[-60:]])[0].strip(": ")
    note("no T-bar of the main mix: agent and HTTP refuse (%s); a saved shortcut, and so OSC, has no step for it" % "; ".join("%s: %s" % x for x in lacking.items()))
    desk.busy()
    must("the movies are longer than the show", d.status()["frame"] < LENGTH - 5 * FPS, "frame %d of %d: the computer was too slow for this script" % (d.status()["frame"], LENGTH))
    d.stop()
    note("orders whose outcome the daemon could not say in time, and which were asked again: %s" % (d.again or "none"))

    seen = pictures(CLIP)
    wrong, cuts, fades, bars = judge(desk.plan, seen)
    for line in wrong[:12]:
        note("WRONG " + line)
    check("the recording has %d of %d cuts on one frame: no picture mixed, repeated or left out" % (cuts, ROUNDS * 5), cuts == ROUNDS * 5, "%d pictures" % len(seen))
    check("every fade is a straight line of the same length from every surface", sorted(fades) == sorted(DOORS) and sum(fades.values()) == 6, fades)
    check("the T-bar's stops are in the recording, taken and let go", bars == 6, bars)
    check("and nothing else is in it", not wrong)


run("surface_parity", main)
