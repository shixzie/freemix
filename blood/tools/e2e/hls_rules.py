"""The rules for a live media playlist and its master that can be checked without Apple's tools (RFC 8216 and the
authoring rules for live streams). `mediastreamvalidator` runs only on macOS, so nothing here claims to be it."""
import datetime, re


def date_ms(text):
    return datetime.datetime.fromisoformat(text.replace("Z", "+00:00")).timestamp() * 1000


class Rules:
    """Give it every version of one playlist that a viewer has read, in order. `bad` collects what is wrong."""

    def __init__(self, name):
        self.name, self.seen, self.bad = name, {}, []
        self.target = self.first = self.last = None
        self.over = False

    def say(self, what):
        if what not in self.bad:
            self.bad.append(what)

    def look(self, text):
        """The segments of this version: (number, address, seconds, discontinuity number, date or None, cut)."""
        lines = text.split("\n")
        if lines[0] != "#EXTM3U" or lines[-1] != "":
            self.say("no EXTM3U or no last line end")
        for tag in ("VERSION:", "TARGETDURATION:", "MEDIA-SEQUENCE:"):
            if sum(l.startswith("#EXT-X-" + tag) for l in lines) != 1:
                self.say("not exactly one " + tag)
        if self.over and text != self.last:
            self.say("changed after its end")
        number = breaks = target = 0
        length, date, cut, out = None, None, False, []
        for l in lines[1:]:
            tag, _, value = l.partition(":")
            if tag == "#EXT-X-TARGETDURATION":
                target = int(value)
                if self.target not in (None, target):
                    self.say("the target duration went from %d to %d" % (self.target, target))
                self.target = target
            elif tag == "#EXT-X-MEDIA-SEQUENCE":
                number = int(value)
            elif tag == "#EXT-X-DISCONTINUITY-SEQUENCE":
                breaks = int(value)
                if out or cut:
                    self.say("the discontinuity sequence comes too late")
            elif l == "#EXT-X-DISCONTINUITY":
                breaks, cut = breaks + 1, True
            elif tag == "#EXT-X-PROGRAM-DATE-TIME":
                date = date_ms(value)
            elif tag == "#EXTINF":
                length = float(value.split(",")[0])
            elif l and not l.startswith("#"):
                if length is None:
                    self.say(l + " has no length")
                    length = 0
                if int(length + 0.5) > target:
                    self.say("%s lasts %.3f s, more than %d" % (l, length, target))
                if out and out[-1][4] is not None and date is not None:
                    follows = out[-1][4] + out[-1][2] * 1000
                    if (abs(date - follows) > 2) if not cut else (date < follows - 100):
                        self.say("%s is dated %.0f ms off" % (l, date - follows))
                row = (number, l, length, breaks, date, cut)
                old = self.seen.get(number)
                if old and old != row:
                    self.say("number %d was %s and is %s" % (number, old, row))
                if not old and self.seen and number != max(self.seen) + 1:
                    self.say("%d follows %d" % (number, max(self.seen)))
                if not old and self.seen and breaks != self.seen[max(self.seen)][3] + cut:
                    self.say("the discontinuity number at %d is %d after %d" % (number, breaks, self.seen[max(self.seen)][3]))
                self.seen[number] = row
                out.append(row)
                number, length, date, cut = number + 1, None, None, False
        if not out:
            self.say("empty")
            return out
        if out[0][4] is None:
            self.say("begins without a date")
        if self.first is not None and out[0][0] < self.first:
            self.say("the media sequence went back")
        if self.first not in (None, out[0][0]) and sum(r[2] for r in out) < 3 * target:
            self.say("less than three target durations are left")
        self.first, self.last, self.over = out[0][0], text, "#EXT-X-ENDLIST" in text
        if self.over and lines[-2] != "#EXT-X-ENDLIST":
            self.say("something follows the end")
        return out


def master(text, peaks):
    """What is wrong with a master playlist. `peaks`: the most bits per second any segment of each address needed."""
    bad = []
    groups = {re.search(r'GROUP-ID="([^"]*)"', l).group(1): re.search(r'URI="([^"]*)"', l).group(1) for l in text.split("\n") if l.startswith("#EXT-X-MEDIA:")}
    lines = text.split("\n")
    rows = [(lines[i], lines[i + 1]) for i in range(len(lines)) if lines[i].startswith("#EXT-X-STREAM-INF:")]
    if len(rows) < 2 or lines[0] != "#EXTM3U" or "#EXT-X-INDEPENDENT-SEGMENTS" not in lines:
        bad.append("not a master of several renditions")
    for info, address in rows:
        for need in ("BANDWIDTH=", "AVERAGE-BANDWIDTH=", "CODECS="):
            if need not in info:
                bad.append("%s has no %s" % (address, need))
        if "avc1" in info and not ("RESOLUTION=" in info and "FRAME-RATE=" in info):
            bad.append(address + " has a picture without size or rate")
        said = int(re.search(r":BANDWIDTH=(\d+)", info).group(1))
        need = peaks[address]
        group = re.search(r'AUDIO="([^"]*)"', info)
        if group and groups.get(group.group(1)) not in (None, address):
            need += peaks[groups[group.group(1)]]
        elif group and group.group(1) not in groups:
            bad.append(address + " names no group")
        # Apple allows a live stream's segments a quarter more than was declared.
        if need > said * 1.25:
            bad.append("%s needs %d and declares %d" % (address, need, said))
    return bad
