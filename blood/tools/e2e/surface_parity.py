"""The run behind surface_parity.sh.

Three numbered movies run side by side, so a picture that is repeated or left out at a cut shows in its number, and one that
is mixed shows in the grey of its lower part. What stands in the recording is held against the list of what was ordered.

Which surface has what: all five cut and fade. The T-bar of the main mix has no route of its own below
/api/switch and no step in a saved shortcut, which is all that OSC can fire. It is moved by an agent (mixes.tbar*), from a
console key (vMix's SetFader), with `freemix-cli remote mix tbar-*`, by vMix over TCP and by vMix's functions over HTTP."""
import collections, re, sys, time, urllib.parse
from program_film import whole_film

sys.path.insert(0, "tools/e2e")
from schedule_media import W
from switcher_kit import WORK, Daemon, Refused, Session, Unknown, check, code, judged, luma, must, new_show, note, run

FPS, LENGTH, ROUNDS, FADE, LONG_FADE = 15, 4000, 20, 15, 180
MARK = {1: 8, 2: 30, 3: 52}         # input: the number its pictures carry
CLIP = WORK + "/program.mp4"
DOORS = ["key", "agent", "HTTP", "vMix", "OSC"]


class Desk:
    def __init__(self, d):
        self.d, self.plan, self.requests = d, [], 0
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

    def agree(self, what, want, old):
        """Every surface comes to say `want`, and says nothing but `old` before that."""
        end = time.monotonic() + 15
        while True:
            seen = self.reads()
            strange = {k: v for k, v in seen.items() if v != want and v != old and not (k == "vMix tally" and isinstance(v[0], list))}
            must(what + ": no surface says anything else", not strange, "%s; from %s to %s" % (strange, old, want))
            if all(v == want for v in seen.values()):
                break
            must(what + ": all surfaces agree", time.monotonic() < end, "wanted %s: %s" % (want, seen))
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
        """A door without a key for a repeat. If nobody knows what became of an order it is not given again, as the first one may
        still come and the show would cut twice. The show itself says that it came."""
        try:
            order()
        except Unknown as why:
            self.d.asked_again(door + ", looked for in the show")
            end = time.monotonic() + 30
            while not moved():
                must("an order by %s whose outcome was unknown is carried out" % door, time.monotonic() < end, why)
                time.sleep(0.05)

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
        a, b = self.at
        self.order(door, "cut")
        self.agree("cut by " + door, (b, a), (a, b))
        self.plan.append(("cut", door, a, b))
        self.settle()

    def fade(self, door):
        a, b = self.at
        self.order(door, "fade")
        self.agree("fade by " + door, (b, a), (a, b))
        self.plan.append(("fade", door, a, b))
        self.settle()

    def choose(self, door, number):
        """The Preview selection. A shortcut of the show has none, so OSC does without."""
        a, b = self.at
        {"key": lambda: self.once(door, lambda: self.d.press("P " + str(number)), lambda: self.d.status()["desired_preview"] == number),
         "agent": lambda: self.d.order("switcher.preview", "switch", "operator", input=str(number)),
         "HTTP": lambda: self.d.post("/api/switch/preview", input=number),
         "vMix": lambda: self.once(door, lambda: self.d.function("PreviewInput", Input=number), lambda: self.d.status()["desired_preview"] == number)}[door]()
        self.agree("Preview by " + door, (a, number), (a, b))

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
        elif door == "agent":
            if not d.agent("show.get", key="viewer")["manual"]:
                d.order("mixes.tbarStart", "switch", "operator", mix=1, effect="fade")
            if fader in (0, 255):
                d.order("mixes.tbarFinish" if fader else "mixes.tbarCancel", "switch", "operator", mix=1)
            else:
                d.order("mixes.tbarMove", "switch", "operator", mix=1, position=fader * 10000 // 255)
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
            door, end = doors[n % len(doors)], share in (0, 1)
            if end:
                self.once(door, lambda: self.bar_to(door, share), lambda: not self.d.agent("show.get", key="viewer")["manual"])
            else:
                for _ in range(5):
                    try:
                        self.bar_to(door, share)
                        break
                    except Unknown:                 # the same position twice is the same picture
                        self.d.asked_again(door)
            if end:
                self.agree(name, (b, a) if share else (a, b), (a, b))
            else:
                self.held(name)
            self.settle(6)
        self.plan.append(("bar", name, a, b, shares))

    def busy(self):
        """While a long fade runs, a cut from any surface is refused, because of the fade, and the fade goes on. A surface is asked
        only while 5 s of the fade are left; those that are not reached in one fade are asked in the next."""
        refused, fades = {}, 0
        while len(refused) < len(DOORS):
            must("every surface has its turn within six long fades", fades < 6, refused)
            fades += 1
            a, b = self.at
            self.d.post("/api/switch/transition", kind="fade", duration_ms=1000 * LONG_FADE // FPS)
            for door in [d for d in DOORS if d not in refused]:
                before, begins = self.d.status(), time.monotonic() + 5
                # Until its first picture a fade that runs is 0 frames old. A quick machine is asked again before that.
                while before["transition_duration_frames"] and before["transition_elapsed_frames"] == 0 and time.monotonic() < begins:
                    time.sleep(0.02)
                    before = self.d.status()
                if not 0 < before["transition_elapsed_frames"] < LONG_FADE - 5 * FPS:
                    break
                if door == "OSC":
                    refused[door] = self.osc_refused(before["revision"], 6 - a - b)
                else:
                    try:
                        self.order(door, "cut")
                        refused[door] = "it was taken"
                    except Refused as why:
                        refused[door] = str(why)
                if not self.reason(door, refused[door]):
                    must("a cut during a running fade is refused by every surface, because of the fade", False, {door: refused[door][:300], "the show": self.d.status()})
            self.agree("long fade %d" % fades, (b, a), (a, b))
            self.plan.append(("fade", "HTTP", a, b, LONG_FADE))
            self.settle()
        taken = {k: v[:300] for k, v in refused.items() if not self.reason(k, v)}
        check("a cut during a running fade is refused by every surface, because of the fade", not taken and len(refused) == len(DOORS), taken or "the reason transition_in_progress from the agent and with 409 from HTTP; its sentence from key and vMix; OSC has no answer, the order after it was carried out and it was not")
        self.long_fades = fades

    @staticmethod
    def reason(door, said):
        """Whether this is the refusal that was asked for. HTTP and the agent give its code, a console the sentence for the operator."""
        if door == "OSC":
            return said == ""
        if door == "HTTP":
            return ": 409 " in said and '"reason":"transition_in_progress"' in said.replace(" ", "")
        return ("transition_in_progress" if door == "agent" else "a transition is in progress; wait for it to finish") in said

    def osc_refused(self, revision, free):
        """OSC never answers, and a lost packet looks like a refused one. So the cut is sent three times, and after it, from the
        same place, a shortcut that a fade does not keep from working: when that one is seen, the cuts have been read. Empty if
        the cuts did nothing, and then only the second shortcut raised the revision."""
        for turn in range(5):
            for _ in range(3):
                self.requests += 1
                self.d.osc_send("cut", revision, "parity-%d" % self.requests)
            self.requests += 1
            self.d.osc_send("sign%d" % free, revision, "parity-%d" % self.requests)
            pause = time.monotonic() + 1
            while time.monotonic() < pause:
                now = self.d.status()
                if now["revision"] != revision:
                    same = (now["desired_program"], now["desired_preview"], now["transition_duration_frames"]) == (self.at[1], self.at[0], LONG_FADE)
                    return "" if same and now["revision"] == revision + 1 else "the show moved on from revision %d to %s" % (revision, now)
                time.sleep(0.03)
            self.d.asked_again("OSC during the fade")
        return "nothing that OSC sent was carried out"


# ------------------------------------------------------------------ the judge

def pictures(path):
    """(mark or None, number, grey of the lower part) of every recorded picture."""
    out = []
    for raw in luma(path):
        body = b"".join(raw[y * W + 200:y * W + 310] for y in range(40, 160, 8))
        out.append((*(code(raw) or (None, 0)), sum(body) / len(body)))
    return out


def judge(plan, seen, holes=0):
    """Holds the recording to the plan from its first picture to its last. `holes`: ticks that the daemon says it left out; it
    repeats the picture before them, and there may be just so many repeats. (what is wrong, (pictures missing, pictures twice beside
    those ticks, pictures by which a fade is shorter), where, cuts on one frame, fades by surface, bars, black pictures at the start)"""
    number = {mark: n for n, mark in MARK.items()}
    # As the encoder got it: the movie is full-range grey, the recording has 16 for black and 235 for white.
    grey = {n: 16 + (64 + 3 * mark) * 219 / 255 for n, mark in MARK.items()}
    # A picture is of one input only if it has the input's code and its plain grey.
    whole = [number.get(mark) if mark in number and abs(level - grey[number[mark]]) < 2 * 219 / 255 else None for mark, _, level in seen]
    wrong, cuts, fades, bars, repeats, where, steps = [], 0, {}, 0, 0, [], collections.defaultdict(collections.Counter)
    # The recorder starts with the daemon, and Program is black until the first movie is decoded.
    # A late picture is in the first two: the one before stands in its place, and then its number is missing.
    missing, twice, shorter = 0, 0, 0
    at = next((i for i, x in enumerate(seen) if x[0] is not None or abs(x[2] - 16) > 0.5), len(seen))
    black = at
    if at == len(seen) or whole[at] != plan[0][2]:
        return ["the recording begins with %s, not with input %d" % (seen[at:][:1], plan[0][2])], (0, 0, 0), [], 0, {}, 0, black
    for i in range(at + 1, len(seen)):
        if whole[i] is not None and whole[i - 1] is not None:
            ahead = seen[i][1] - seen[i - 1][1]
            if whole[i] != whole[i - 1]:
                steps[(whole[i - 1], whole[i])][ahead - 1] += 1
            elif ahead == 0:
                repeats += 1
            elif ahead > 1:
                missing += ahead - 1
                where.append("picture %d: %d, then %d" % (i, seen[i - 1][1], seen[i][1]))
            elif ahead != 1:
                wrong.append("a movie goes back at picture %d: %d, then %d" % (i, seen[i - 1][1], seen[i][1]))
    if repeats > holes:
        twice += repeats - holes
        where.append("%d pictures repeat the one before, and the daemon left out %d ticks" % (repeats, holes))
    # Every movie goes on by one picture a tick, on air or not. So a cut goes to the next number, but for how far apart the two
    # movies started. That is the same at every cut between them, and there and back it is nothing.
    apart = {pair: count.most_common(1)[0][0] for pair, count in steps.items()}
    for (a, b), by in apart.items():
        if a < b and by + apart.get((b, a), -by):
            wrong.append("from input %d to %d the numbers move by %+d, and back by %+d" % (a, b, by, apart[(b, a)]))
    # A movie that had no picture for some ticks stays behind the others. That is counted where it is first seen, not at each cut.
    # One odd cut may as well be a picture that is missing in the recording just there. Then the next cut fits what was before it.
    behind = dict.fromkeys(MARK, 0)
    before = behind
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
            odd = 0 if gap else seen[at][1] - (seen[last][1] + 1 + apart[(a, b)])
            if odd != behind[b] - behind[a] and odd == before[b] - before[a]:
                behind = before
            by = 0 if gap else odd - behind[b] + behind[a]
            if gap:
                wrong.append("%s: %d mixed pictures; number %d follows %d" % (name, len(gap), seen[at][1], seen[last][1]))
            elif by:
                before, behind = behind, {**behind, b: behind[b] + by}
                missing, twice = missing + max(0, by), twice + max(0, -by)
                where.append("%s: number %d follows %d, which is %+d" % (name, seen[at][1], seen[last][1], by))
            else:
                cuts += 1
        elif kind == "fade":
            long = step[4] if len(step) > 4 else FADE
            # A share below 0.03 passes for a whole picture: that hides a few at both ends of a long fade, none of a short one.
            hidden = int(0.03 * long)
            # A tick that was left out holds a mixed picture too. Only then may one be there twice.
            # In a long fade neighbours have the same grey anyway: there the ticks left out may only add to the length.
            fine = abs(grey[b] - grey[a]) / long < 2
            if holes and not fine:
                gap = [v for i, v in enumerate(gap) if i == 0 or abs(v - gap[i - 1]) > 0.3 / long]
            more = holes if fine else 0
            bent = min(max((min(abs(v - (i + k - r) / long) for r in range(more + 1)) for i, v in enumerate(gap)), default=1) for k in range(1, hidden + 2))
            if not long - 1 - 2 * hidden <= len(gap) <= long - 1 + more or bent > 0.03 or gap != sorted(gap):
                text = "%s: %d mixed pictures of %d, at most %.3f off the line: %s" % (name, len(gap), long - 1, bent, " ".join("%.2f" % v for v in gap))
                # The same line with some of its pictures twice or missing: each stands at a step of it, and none goes back. If more
                # than a third is missing it is no fade any more.
                spots = [round(v * long) for v in gap]
                once = len(gap) if fine else len(set(spots))
                lacks, again = max(0, long - 1 - 2 * hidden - once), max(0, len(gap) - (long - 1 + more)) if fine else len(spots) - once
                line = spots == sorted(spots) and all(abs(v - k / long) <= 0.03 and 0 < k < long for v, k in zip(gap, spots))
                if line and 3 * lacks <= long and lacks + again:
                    missing, twice, shorter = missing + lacks, twice + again, shorter + max(0, lacks - again)
                    where.append(text)
                else:
                    wrong.append(text)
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
    return wrong, (missing, twice, shorter), where, cuts, fades, bars, black


def main():
    bundle = new_show("parity", FPS, [(n, "Camera %d" % n, mark, LENGTH, 0) for n, mark in MARK.items()], 1, 2)
    d = Daemon(bundle, "--record-program", CLIP, "--record-on-start")
    for words in (["F1", "cut"], ["F2", "auto %d" % FADE], *(["P %d" % n, "preview %d" % n] for n in MARK),
                  *([key, "vmix SetFader Value=%d" % value] for key, value in (("F5", 64), ("F6", 128), ("F7", 191), ("F8", 255), ("F9", 0)))):
        r = d.keymap("set", *words)
        must("the console takes the key " + words[0], r.returncode == 0, r.stderr)
    d.remote("shortcut", "add", "1", "Cut", "osc=cut", "do", "cut")
    d.remote("shortcut", "add", "2", "Fade", "osc=fade", "do", "fade:preview:%d" % FADE)
    for n in MARK:                                  # an order that changes nothing in the picture: the movie plays already
        d.remote("shortcut", "add", str(2 + n), "Sign %d" % n, "osc=sign%d" % n, "do", "media:%d:play" % n)
    desk = Desk(d)
    desk.settle(FPS)
    desk.agree("the start", (1, 2), (1, 2))

    for n in range(ROUNDS):
        chooser = DOORS[n % 4]
        a, b = desk.at
        desk.choose(chooser, 6 - a - b)
        for door in DOORS[n % 5:] + DOORS[:n % 5]:
            desk.cut(door)
    check("%d cuts, %d from each of %s: after each, five surfaces name the same Program and Preview" % (ROUNDS * 5, ROUNDS, ", ".join(DOORS)), sum(p[0] == "cut" for p in desk.plan) == 100)

    for door in DOORS:
        desk.fade(door)
    check("a fade of %d frames from each surface ends in the same state everywhere" % FADE, True)
    bars = ["key", "remote CLI", "vMix", "vMix over HTTP"]
    for door in bars + ["agent"]:
        desk.bar([door], [0.25, 0.5, 0.75, 1])
    desk.bar(bars, [0.25, 0.5, 0.75, 1])
    # Another surface ended that move, so the daemon ignores the values of the keys and of vMix over TCP until ten seconds pass without
    # one (VMIX_PULL_WORDS in pkgs/api/vmix_host.blood; docs/spec/server-client-protocol.md, "SetFader remembers the T-bar").
    # The surfaces are read meanwhile, or the control session would answer no heartbeat and be closed.
    end = time.monotonic() + 11
    while time.monotonic() < end:
        desk.reads()
        time.sleep(0.5)
    desk.bar(bars[::-1], [0.25, 0.5, 0.25, 0])
    check("the T-bar from each of %s and agent, and two moves shared by the first four: every surface follows" % ", ".join(bars), True)
    lacking = {}
    for name, order in (("HTTP", lambda: d.post("/api/switch/tbar", position=5000)),):
        try:
            order()
        except Refused as why:
            lacking[name] = (re.search(r'"code":"\w+"|: \d\d\d', str(why)) or [str(why)[-60:]])[0].strip(": ")
    note("no T-bar of the main mix: HTTP refuses (%s); a saved shortcut, and so OSC, has no step for it" % "; ".join("%s: %s" % x for x in lacking.items()))
    desk.busy()
    must("the orders are done before the movies end", d.status()["frame"] < LENGTH - 5 * FPS, "frame %d of %d" % (d.status()["frame"], LENGTH))
    d.stop()
    note("orders whose outcome the daemon could not say in time, and which were asked again: %s" % (d.again or "none"))

    seen = pictures(whole_film(CLIP))
    holes = d.holes().get("recorder 1", 0)
    wrong, off, where, cuts, fades, bars, black = judge(desk.plan, seen, holes)
    for line in wrong[:12] + where[:12]:
        note("WRONG " + line)
    # The movie that is short of a picture is on Program or comes to it; there are no others.
    late, (missing, twice, shorter) = d.late.get("recorder 1", 0), off
    counted = missing <= late and twice <= late + sum(d.starved.values()) and shorter <= d.lost.get("recorder 1", 0)
    off = max(off)
    note("of recorder 1 the daemon counts %d ticks left out and %d pictures late; movies without a picture: %s" % (holes, d.late.get("recorder 1", 0), d.starved or "none"))
    judged("the recording has %d of %d cuts on one frame: no picture mixed, repeated or left out" % (cuts, ROUNDS * 5), wrong or off == 0 and cuts != ROUNDS * 5, off, counted, "%d pictures, the first %d of them black as no movie was decoded yet; the show left out %d ticks" % (len(seen), black, holes))
    judged("every fade is a straight line of the same length from every surface", wrong or off == 0 and (sorted(fades) != sorted(DOORS) or sum(fades.values()) != 5 + desk.long_fades), off, counted, fades)
    judged("the T-bar's stops are in the recording, taken and let go", bars != 7, 0, True, bars)
    judged("and nothing else is in it, from the first picture to the last", wrong, off, counted)


# ------------------------------------------------------------------ the judge judged

def self_test():
    """Recordings made up here. The right ones pass, and each with a fault in it is refused."""
    plan, film, at = [], [], (1, 2)
    grey = {n: 16 + (64 + 3 * mark) * 219 / 255 for n, mark in MARK.items()}
    def show(n, times=1):
        for _ in range(times):
            film.append((MARK[n], 50 + len(film) + (n == 1), grey[n]))
    film += [(None, 0, 16.0)] * 3
    show(1, 6)
    for k in range(12):
        a, b = at
        if k % 4 == 3:
            film += [(None, 0, grey[a] + (grey[b] - grey[a]) * i / FADE) for i in range(1, FADE)]
            plan.append(("fade", "HTTP", a, b))
        else:
            plan.append(("cut", "key", a, b))
        show(b, 8)
        at = (b, a) if k % 2 else (b, 6 - a - b)
    def expect(what, seen, bad=True, holes=0, off=0):
        """`off`: how many pictures twice or missing are all that is wrong. Those the daemon may explain, anything else not."""
        wrong, short, where = judge(plan, seen, holes)[:3]
        short = max(short)
        must("self-test: %s is %s" % (what, "refused as %d pictures twice or missing" % off if off else "refused" if bad else "accepted"), bool(wrong) == (bad and not off) and (short == off or bool(wrong)), (wrong[:3], where[:3], short))
    first = 9                                       # the first picture after the first cut
    late = film[:]                                  # every cut to input 2 or 3 leaves out a picture of it, there and back
    for i in range(len(film) - 1, 0, -1):
        if film[i][0] and film[i - 1][0] and film[i][0] != film[i - 1][0]:
            late[i:] = [(m, k + 1, g) for m, k, g in late[i:]]
    expect("a right recording", film, False)
    expect("a foreign picture before the first of input 1", film[:1] + [(MARK[3], 48 + i, grey[3]) for i in range(2)] + film[1:])
    expect("a mixed picture before the first of input 1", film[:1] + [(None, 0, 60.0)] + film[1:])
    expect("a recording in which every cut leaves out a picture", late)
    expect("a mixed picture at a cut", film[:first] + [(None, 0, (grey[1] + grey[2]) / 2)] + film[first:])
    expect("a picture that is left out at a cut", film[:first] + film[first + 1:], off=1)
    expect("a picture that is left out between two cuts", film[:first + 3] + film[first + 4:], off=1)
    expect("a late picture, the one before in its place,", film[:first + 3] + [film[first + 2]] + film[first + 4:], off=1)
    expect("a late picture right before a cut", film[:first - 1] + [film[first - 2]] + film[first:], off=1)
    expect("a late picture right after a cut", film[:first] + [film[first - 1]] + film[first + 1:], off=1)
    expect("the same with another input on Program for one picture", film[:first + 3] + [(MARK[3], film[first + 3][1], grey[3])] + film[first + 5:])
    twice = film[:first] + film[first - 1:]
    expect("a picture that is there twice", twice, off=1)
    expect("the same where the daemon left out a tick", twice, False, 1)
    fade = next(i for i, x in enumerate(film) if x[0] is None and i > first)
    expect("a fade that lacks a picture", film[:fade + 3] + film[fade + 4:], off=1)
    late = film[:fade + 3] + [film[fade + 2]] + film[fade + 4:]
    expect("a fade with a late picture", late, off=1)
    must("self-test: a late picture leaves a fade as long as it was, a missing one does not", (judge(plan, late)[1][2], judge(plan, film[:fade + 3] + film[fade + 4:])[1][2]) == (0, 1))
    expect("a fade with a picture twice", film[:fade + 3] + film[fade + 2:], off=1)
    slow = [(MARK[1], 50 + i, grey[1]) for i in range(5)] + [(None, 0, float(round(grey[1] + (grey[2] - grey[1]) * i / LONG_FADE))) for i in range(1, LONG_FADE)] + [(MARK[2], 300 + i, grey[2]) for i in range(5)]
    def long_fade(what, seen, bad, holes):
        wrong, off = judge([("fade", "HTTP", 1, 2, LONG_FADE)], seen, holes)[:2]
        must("self-test: a long fade %s is %s" % (what, "refused" if bad else "accepted"), bool(wrong or any(off)) == bad, (wrong[:2], off))
    long_fade("in whole grey levels", slow, False, 0)
    long_fade("in a show that left out ticks elsewhere", slow, False, 16)
    long_fade("with three ticks left out in it", slow[:90] + [slow[89]] * 3 + slow[90:], False, 3)
    long_fade("with three ticks that the daemon does not know of", slow[:90] + [slow[89]] * 14 + slow[90:], True, 0)
    long_fade("that is a third shorter", slow[:5] + slow[5:-5:3] + slow[6:-5:3] + slow[-5:], True, 16)
    waits, on = [], 0                               # input 2 waits for three ticks while it is not on air
    for i, x in enumerate(film):
        on += i > 60 and x[0] == MARK[1]
        waits.append((x[0], x[1] - 3, x[2]) if x[0] == MARK[2] and on else x)
    expect("a movie that waited off air for three ticks, however many cuts follow,", waits, off=3)
    expect("a fade that is shorter", film[:fade] + [(None, 0, grey[1] + (grey[2] - grey[1]) * i / 9) for i in range(1, 9)] + film[fade + FADE - 1:])
    expect("a cut in place of a fade", [x for i, x in enumerate(film) if not fade <= i < fade + FADE - 1])
    expect("another input after the last order", film + [(MARK[6 - sum(at)], 50 + len(film), grey[6 - sum(at)])])
    print("PASS self-test of surface_parity", flush=True)


if __name__ == "__main__":
    if sys.argv[1:] == ["--self-test"]:
        run("the self-test", self_test)
    run("surface_parity", main)
