"""Turns the pages of a slideshow every way that is not an operator's hand. Run by script_pages_daemon.sh."""
import json, os, struct, subprocess, time, zlib
from web_cdp import BIN, WORK, Failed
from wasm_daemon import Session, Show, expect, judge, passed

DECK, BARS, PAGES = 50, 1, 5     # IDs. A script names an input by its place in the list instead, and the deck is the fifth.
WALK, ENDS, WRONG, MODULE = 1, 2, 3, 4      # script numbers

TURNS = """(module
  (import "freemix_v1" "page_goto" (func $goto (param i32 i32 i64)))
  (import "freemix_v1" "try_page_previous" (func $back (param i32 i32) (result i32)))
  (import "freemix_v1" "log" (func $log (param i32 i32)))
  (memory 1)
  (data (i32.const 0) "back")
  (func (export "run")
    (call $goto (i32.const 5) (i32.const 0) (i64.const 3))
    (if (call $back (i32.const 5) (i32.const 0)) (then (call $log (i32.const 0) (i32.const 4))))))
"""


def grey(level, path):
    part = lambda kind, body: struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))
    rows = b"".join(b"\0" + bytes([level]) * 32 for _ in range(18))
    with open(path, "wb") as f:
        f.write(b"\x89PNG\r\n\x1a\n" + part(b"IHDR", struct.pack(">IIBBBBB", 32, 18, 8, 0, 0, 0, 0)) + part(b"IDAT", zlib.compress(rows)) + part(b"IEND", b""))


class Deck(Show):
    """A new project whose input 50 is a slideshow that stands on each page until somebody turns it."""
    def start(self):
        if not os.path.exists(self.bundle): self.build()
        super().start()

    def build(self):
        subprocess.run([os.path.join(BIN, "freemix-cli"), "new", self.bundle], check=True, stdout=subprocess.DEVNULL, env=self.env())
        pics = os.path.join(self.bundle, "assets", "pics")
        os.makedirs(pics)
        for n in range(PAGES): grey(40 + 40 * n, os.path.join(pics, "p%d.png" % n))
        path = os.path.join(self.bundle, "project.json")
        whole = json.load(open(path))
        project = whole["project"]
        row, strip = json.loads(json.dumps(project["inputs"][0])), json.loads(json.dumps(project["input_audio_strips"][0]))
        config = {"source": {"Folder": {"folder": "asset://pics"}}, "slide_frames": 1000000, "transition": "Cut", "transition_frames": 0}
        row.update(id={"value": DECK}, name="Deck", kind={"Slideshow": {"config": config}})
        strip["input"] = {"value": DECK}
        project["inputs"].append(row)
        project["input_audio_strips"].append(strip)
        project["main_mix"] = {"desired_program": {"value": DECK}, "desired_preview": {"value": BARS}}
        with open(path, "w") as f: json.dump(whole, f)

    def page(self):
        """The page on air, counted from 1, or what the daemon says while there is none."""
        try: shown = json.loads(self.script("page", str(DECK), "show", "--json"))
        except Failed as why: return str(why)[-200:]
        return shown["on_air"] if shown["pages"] == PAGES else "%d pages" % shown["pages"]

    def at(self, page, what):
        """The show stands on `page` and stays there."""
        end = time.monotonic() + 20
        while (got := self.page()) != page:
            expect(time.monotonic() < end, "%s: page %d is awaited, not %s" % (what, page, got))
            time.sleep(0.05)
        time.sleep(0.5)
        got = self.page()
        expect(got == page, "%s: the show went on from page %d to %s" % (what, page, got))

    def runs(self, script):
        self.script("script", "run", str(script))
        return self.ended_log(script)


def main():
    show = Deck("pages", media=("--native-media",))
    walk = "page_next 5\npage_next 5\nwait 5\npage_next 5\n"
    show.script("script", "create", str(WALK), "Walk", "text:" + walk, "--as-admin")
    show.script("script", "create", str(ENDS), "Ends", "text:page_last 5\npage_next 5\nwait 10\npage_first 5\npage_previous 5\n", "--as-admin")
    show.script("script", "create", str(WRONG), "Wrong", "text:page_goto 5, 4\nlet ok = try page_next %d\n" % BARS, "--as-admin")
    path = os.path.join(WORK, "turns.wat")
    open(path, "w").write(TURNS)
    show.script("script", "create", "--wat", path, str(MODULE), "Module", "--as-admin")
    show.at(1, "a new show")

    trial = show.asked("script", "try", str(WALK))["trial"]
    lines = [(r["at"], r["text"]) for r in trial["lines"] if r.get("verdict") == "accepted"]
    expect(trial["state"] == "done" and lines == [(0, "page_next 5"), (0, "page_next 5"), (5, "page_next 5")], "the trial: %s" % trial)
    show.at(1, "after a trial")
    passed("a trial lists three page turns as accepted and the show stands on page 1")

    said = show.runs(WALK)
    expect(said[-1][0] == "done", "the walk ended with %s" % said)
    show.at(4, "two turns on one frame and one later")
    said = show.runs(ENDS)
    expect(said[-1][0] == "done", "the walk to the ends ended with %s" % said)
    show.at(1, "past both ends")
    passed("a script turned the pages it named, two on one frame, and both ends held")

    said = show.runs(WRONG)
    # At line 2, the turn of the bars. Line 1 is good: with a wrong input it would be refused there.
    expect(said[-1] == ("failed", "script_failed:refused:2:1") and show.run_state(WRONG) == "faulted", "a turn of bars ended with %s" % said)
    show.at(1, "after a part that was dropped")
    passed("a turn of an input without pages stops the script, also after try, and the part before it turns nothing")

    said = show.runs(MODULE)
    expect(("said", "back") in said and said[-1][0] == "done", "the module ended with %s" % said)
    show.at(3, "a module's page_goto and try_page_previous")
    passed("a module turned the pages and read that its try was accepted")

    steps = [{"kind": "page", "input": str(DECK), "page": 4}, {"kind": "wait", "frames": 200}, {"kind": "page", "input": str(DECK), "page": 1}]
    show.agent("cuesheets.create", {"list": "1", "name": "Talk", "cues": [{"cue": "1", "name": "A", "autoFollow": False, "steps": steps}]}, "edit,media")
    read = json.loads(show.cli("agent", "call", "cuesheets.get", '{"list": "1"}', "--control", "127.0.0.1:%d" % show.control, "--grant", "graphics-read"))
    expect('"page": 4' in json.dumps(read), "the saved cue: %s" % read)
    show.script("cue", "go", "1", "1")
    show.until("the cue shows page 5", lambda: show.page() == 5)
    show.at(2, "the cue's second step")
    passed("a cue went to its two pages")

    editor = Session(show, show.keys["admin"], "Admin")
    editor.order("save-1", {"Shortcut": {"operation": {"Create": {"shortcut": 1, "spec": {"name": "Page 4", "enabled": True, "key": None, "osc": None,
                 "action": {"Actions": {"0": [{"Page": {"input": {"Input": {"0": DECK}}, "navigation": {"Goto": {"0": 3}}}}]}}}}}}})
    editor.close()
    show.script("shortcut", "run", "1")
    show.at(4, "the shortcut")
    passed("a shortcut went to its page")

    show.stop()
    show.start()
    show.at(1, "after a restart")
    passed("a restarted show begins on its first page and repeats no turn")
    show.stop()


judge(main)
