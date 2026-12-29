"""Adapters that change a real show, one change each, and whom the events and the journal name. Run by actors_daemon.sh."""
import json, os, time, tty
from datetime import datetime, timedelta, timezone
from web_cdp import WORK
from web_daemon import Daemon
from wasm_daemon import Session, Show, expect, judge, passed

TITLE, CARD = 5, "/proc/asound/card1"


def protected(name, value):
    """A launch file as the daemon wants it: in a folder and with rights that nobody else can write to."""
    path = os.path.join(WORK, "launch", name)
    os.makedirs(os.path.dirname(path), mode=0o700, exist_ok=True)
    with open(path, "w") as f: f.write(value if isinstance(value, str) else json.dumps(value))
    os.chmod(path, 0o600)
    return path


class Panel:
    """A pseudo-terminal in raw mode in place of /dev/snd/midiC1D0."""
    def __init__(self):
        self.master, self.slave = os.openpty()
        tty.setraw(self.slave)
        os.symlink(os.ttyname(self.slave), "/dev/snd/midiC1D0")
        os.makedirs(CARD, exist_ok=True)
        with open(CARD + "/midi0", "w") as f: f.write("Desk\n\nOutput 0\n  Tx bytes     : 0\nInput 0\n  Rx bytes     : 0\n")

    def press(self, note):
        os.write(self.master, bytes([0x90, note, 127]))
        time.sleep(0.05)
        os.write(self.master, bytes([0x80, note, 0]))


def journal(show): return open(show.bundle + "/journal/journal.log", errors="replace").read()


def makers(show):
    """{revision: key of the change that made it}, as the journal has it. The first change 10 s after the last checkpoint makes the daemon write its
    journal anew: the records go, and it keeps their receipts. So a place in the file says nothing."""
    keys = {}
    for line in journal(show).splitlines():
        entry = json.loads(line.split(" ", 1)[1])
        for receipt in entry["Checkpoint"]["0"]["receipts"] if "Checkpoint" in entry else [entry["Mutation"]["0"].get("receipt")]:
            made = receipt and receipt["outcome"].get("Accepted")
            if made: keys[made["revision"]] = receipt["idempotency_key"]
    return keys


class Judge:
    def __init__(self, show):
        self.show = show

    def one(self, what, act, *wanted, seconds=20):
        """`act` gives these changes and no other, in this order."""
        self.settled()
        # A client that says nothing for long is let go, so each case has its own.
        watch = Session(self.show, self.show.keys["viewer"])
        before = self.show.status()["revision"]
        act()
        self.show.until("%s: %d changes" % (what, len(wanted)), lambda: self.show.status()["revision"] >= before + len(wanted), seconds)
        time.sleep(1.2)
        now = self.show.status()["revision"]
        expect(now == before + len(wanted), "%s made %d changes, not %d" % (what, now - before, len(wanted)))
        named = [watch.named(before + n + 1) for n in range(len(wanted))]
        expect(named == [[w] for w in wanted], "%s: the events name %s, not %s" % (what, named, wanted))
        watch.close()
        keys = makers(self.show)
        for n, name in enumerate(wanted):
            if name.startswith("automation:"): expect(keys.get(before + n + 1, "").startswith(name + "-"), "%s: the journal names %r for revision %d, not %s" % (what, keys.get(before + n + 1), before + n + 1, name))
        passed("%s: events and journal name %s" % (what, " then ".join(wanted)))

    def settled(self):
        while True:
            at = self.show.status()["revision"]
            time.sleep(0.7)
            if self.show.status()["revision"] == at: return


def main():
    show = Show("actors", media=("--native-media",))
    Daemon.make_title(show)
    editor = Session(show, show.keys["admin"], "Admin")
    take = lambda number, name, input: editor.order("save-%d" % number, {"Shortcut": {"operation": {"Create": {"shortcut": number, "spec": {
        "name": name, "enabled": True, "key": None, "osc": None, "action": {"Actions": {"0": [{"Take": {"input": input, "effect": "Cut", "duration_frames": 0}}]}}}}}}})
    take(1, "Panel", {"Input": {"0": 3}})
    take(2, "Rule", {"Input": {"0": 1}})
    editor.close()
    show.agent("cuesheets.create", {"list": "1", "name": "Opener", "cues": [
        {"cue": "1", "name": "A", "autoFollow": False, "steps": [{"kind": "take", "input": "2"}, {"kind": "wait", "frames": 20}, {"kind": "take", "input": "3"}]},
        {"cue": "2", "name": "B", "autoFollow": False, "steps": [{"kind": "take", "input": "1"}]}]}, "edit,switch")
    show.stop()

    rows = protected("feed/score.csv", "home,score\nLynx,1\n")
    feeds = {"version": 1, "sources": [{"id": "score", "interval_ms": 200, "stale_ms": 60000, "file": {"root": os.path.dirname(rows), "path": "score.csv"}, "format": "csv"}],
             "titles": [{"id": "m-score", "source": "score", "input": TITLE, "row": 0, "fields": [{"field": 1, "column": "home", "kind": "text"}]}]}
    surface = {"version": 1, "devices": [{"id": "desk", "midi": "Desk", "role": "operator"}], "buttons": [{"device": "desk", "control": "note.1.60", "action": "shortcut.1"}]}
    rules = {"rules": [{"id": 7, "input": 4, "event": "TransitionIn", "shortcut": 2}]}
    panel = Panel()
    show.media += ["--control-surface", protected("surface.json", surface), "--input-triggers", protected("rules.json", rules), "--data-feeds", protected("feeds.json", feeds)]
    show.start()
    time.sleep(2)
    judged = Judge(show)

    judged.one("a button of a control surface", lambda: panel.press(60), "automation:surface")
    judged.one("a cue started by a person, and what follows its wait", lambda: show.script("cue", "go", "1", "1"), "person", "automation:cue:1")
    def enters():
        show.switch("preview", {"input": 4})
        show.switch("cut")
    judged.one("a trigger rule of input 4", enters, "person", "person", "automation:trigger:7")
    def scored():
        with open(rows + ".new", "w") as f: f.write("home,score\nLince,2\n")
        os.chmod(rows + ".new", 0o600)
        os.replace(rows + ".new", rows)
    judged.one("a data feed", scored, "automation:feed:%d" % TITLE)
    show.script("playlist", "set", "off", "1:2:60:cut", "2:3:60:cut", key="admin")
    at = datetime.now(timezone.utc) + timedelta(seconds=5)
    show.script("playlist", "times", "set", at.strftime("%Y-%m-%dT%H:%M:%S") + ",UTC,entry=1", key="admin")
    judged.one("a timed start, and the playlist that goes on", lambda: None, "automation:schedule", "automation:playlist", "automation:playlist")
    # The names stand in the journal itself, so they are there after a restart.
    show.stop()
    show.start()
    text = journal(show)
    for name in ("surface", "cue:1", "trigger:7", "feed:%d" % TITLE, "schedule", "playlist"):
        expect("automation:%s-" % name in text, "after a restart the journal does not name automation:%s" % name)
    show.stop()
    passed("after a restart the journal still names all six")


judge(main)
