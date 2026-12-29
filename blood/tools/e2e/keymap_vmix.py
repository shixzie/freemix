"""Imports vMix shortcut templates with freemix-cli and presses the keys against the real freemixd.

The template that is pressed is made of a shortcut of the fetched export, with only the texts of its
elements changed, so its form is vMix's own. What a key did is read back through `freemix-cli agent`.
"""
import copy, json, os, subprocess, sys
import xml.etree.ElementTree as ET
from web_cdp import BIN, WORK, Failed
from web_daemon import Daemon

TEXT = "Hej ñ 日 & <b>; 100% a+b"


def check(what, good, more=""):
    print(("ok   " if good else "FAIL ") + what + ("" if good else "  " + str(more)[:900]), flush=True)
    if not good:
        raise Failed(what)


class Desk:
    def __init__(self, daemon, name):
        self.d, self.file = daemon, os.path.join(WORK, name)

    def keymap(self, *words, role="operator"):
        done = subprocess.run([os.path.join(BIN, "freemix-cli"), "keymap", self.file, *words], stdin=subprocess.DEVNULL, capture_output=True,
                              text=True, timeout=60, env=self.d.env(FREEMIX_CONTROL_TOKEN=self.d.keys[role]))
        return done.returncode, done.stdout, done.stderr

    def press(self, *keys, role="operator"):
        return self.keymap("press", *keys, "--control", "127.0.0.1:%d" % self.d.control, role=role)

    def read(self, method, values=None, grant=None):
        more = ["--grant", grant] if grant else []
        return json.loads(self.d.cli("agent", "call", method, json.dumps(values or {}), "--control", "127.0.0.1:%d" % self.d.control, *more))

    def program(self):
        now = self.read("show.get")
        return int(now["desiredProgram"]), int(now["desiredPreview"])


def rows(report):
    """The head, and for each shortcut its lines."""
    lines = [line.split("\t") for line in report.splitlines()]
    head = dict(word.split("=", 1) for word in lines[0])
    by = {}
    for line in lines[1:]:
        by.setdefault(int(line[1][1:]), []).append(line)
    return head, by


def exported(path, make):
    """A template with the rows of `make`: key, function, input, value, title."""
    tree = ET.parse(path)
    root = tree.getroot()
    root.find("Name").text = "FreeMix test"
    holder = root.find("Shortcuts")
    model = copy.deepcopy(holder[0])
    for old in list(holder):
        holder.remove(old)
    for key, function, number, value, title in make:
        one = copy.deepcopy(model)
        for name, text in (("ExpandedKey", key), ("Function", function), ("Value", value), ("Title", title), ("Input/Number", str(number)), ("GetInputByNumber", "true")):
            if one.find(name) is None:
                raise Failed("the export has no %s" % name)
            one.find(name).text = text
        holder.append(one)
    out = os.path.join(WORK, "pressed.xml")
    tree.write(out, encoding="utf-8", xml_declaration=True)
    return out


def real_files(desk, where, first):
    path = os.path.join(where, "keyboard.xml")
    want = [(s.findtext("Function"), [s.findtext("ExpandedKey")] + [t.text for t in s.findall("Triggers/*")]) for s in ET.parse(path).getroot().iter("Shortcut")]
    code, out, err = desk.keymap("import-vmix", path)
    check("the replay operator's export is imported", code == 0, err + out)
    head, by = rows(out)
    check("the report has every shortcut and every key of it", len(want) == 58 and head["shortcuts"] == "58" and all(
        sorted(line[2] for line in by.get(n + 1, []) if line[0] != "note") == sorted(keys) for n, (_, keys) in enumerate(want)), out)
    kept = {line[4].split(";")[0].split(" ")[1] for lines in by.values() for line in lines if line[0] == "imported"}
    check("what was imported does what the export says", kept and all(line[4].split(" ")[1] == want[n - 1][0] for n, lines in by.items() for line in lines if line[0] == "imported"), out)
    check("each of the others has a reason", all(line[3] in (want[n - 1][0], "None") and line[-1] for n, lines in by.items() for line in lines if line[0] == "not imported"), out)
    code, listed, _ = desk.keymap("list")
    check("the key file holds as many keys as the report says", listed.startswith("keys=%s\n" % head["keys"]) and int(head["imported"]) >= 30 and "conflict" not in listed, listed)
    before = open(desk.file, "rb").read()
    code, again, _ = desk.keymap("import-vmix", path)
    check("a second import changes nothing", code == 0 and again == out and open(desk.file, "rb").read() == before, again)
    code, out, err = desk.keymap("import-vmix", os.path.join(where, "xtouch.xml"))
    head, by = rows(out)
    check("an export for a MIDI controller is refused, and each of its 67 shortcuts named", code == 1 and head["shortcuts"] == "67" and head["imported"] == "0" and len(by) == 67
          and all("MIDI controller" in lines[0][-1] for lines in by.values()) and open(desk.file, "rb").read() == before, out + err)
    print("     keyboard export: %s" % again.splitlines()[0].replace("\t", " "), flush=True)
    for line in [line for line in again.splitlines()[1:] if first and not line.startswith("imported")]:
        print("     " + line.replace("\t", " | "), flush=True)


def pressed(desk, path):
    d = desk.d
    title = str(d.title)
    if os.path.exists(desk.file):
        os.remove(desk.file)
    template = exported(path, [("F1", "PreviewInput", 3, "", ""), ("F2", "Cut", 0, "", "Go"), ("F3", "SetText", d.title, TEXT, "Name"), ("F4", "SetVolume", 2, "50", ""),
        ("F6", "PreviewInput", 4, "", ""), ("F6", "Cut", 0, "", ""), ("NumPad1", "Cut", 0, "", ""), ("F7", "SendKeys", 0, "{F5}", ""), ("F8", "Cut", 0, "", ""), ("F9", "PreviewInput", 99, "", "")])
    code, _, err = desk.keymap("set", "F8", "preview 1")
    check("a key of the console is there before the import", code == 0, err)
    code, out, err = desk.keymap("import-vmix", template)
    head, by = rows(out)
    check("the template is imported, all but three", code == 0 and head["imported"] == "7" and head["not-imported"] == "3", out + err)
    check("the three are named", "number pad" in by[7][0][-1] and "keystrokes" in by[8][0][-1] and "taken" in by[9][0][-1], out)
    desk.keymap("set", "F10", "take 1")
    check("the show begins with input 1 on Program", desk.press("F10")[0] in (0, 1) and desk.program()[0] == 1, desk.program())
    code, out, err = desk.press("F1", "F2")
    check("the keys F1 and F2 put input 3 on Program", code == 0 and desk.program() == (3, 1), (desk.program(), out, err))
    code, out, err = desk.press("F6")
    check("one key with two shortcuts runs both, in order", code == 0 and desk.program() == (4, 3), (desk.program(), out, err))
    fields = lambda: desk.read("titles.get", {"title": title}, "graphics-read")["fields"]
    check("the title has another text before", fields()[0]["text"] != TEXT, fields())
    code, out, err = desk.press("F3", role="admin")
    check("the key F3 writes the text of the title", code == 0 and fields()[0]["text"] == TEXT, (fields(), out, err))
    level = lambda: next(int(r["gain_millidb"]) for r in desk.read("mixer.get")["strips"] if str(r["input"]) == "2")
    before = level()
    code, out, err = desk.press("F4")
    # vMix's 50 % is an amplitude of 0.5 to the fourth power.
    check("the key F4 sets the volume of input 2", code == 0 and before != level() and abs(level() + 24082) < 60, (before, level(), out, err))
    at = desk.program()
    code, out, err = desk.press("F1", "F2", role="viewer")
    check("a viewer's keys change nothing and say so", code == 1 and "refused" in err and desk.program() == at, (code, out, err))
    code, out, err = desk.press("F9")
    check("a key for an input that is not there says which function failed", code == 1 and "PreviewInput" in err and desk.program() == at, (code, out, err))
    code, out, _ = desk.keymap("import-vmix", template, "--replace")
    code2, listed, _ = desk.keymap("list")
    check("--replace takes the key over", code == 0 and rows(out)[0]["imported"] == "8" and "F8\tvmix Cut" in listed and "F10\ttake 1" in listed, out + listed)


def main():
    where, runs = sys.argv[1], int(sys.argv[2])
    if runs < 1:
        raise Failed("no runs")
    for n in range(1, runs + 1):
        d = Daemon("keys%d" % n)
        try:
            desk = Desk(d, "keymap%d.json" % n)
            real_files(desk, where, n == 1)
            pressed(desk, os.path.join(where, "keyboard.xml"))
        finally:
            d.child.kill()
            d.child.wait(30)
        print("PASS keymap_vmix run %d of %d" % (n, runs), flush=True)


try:
    main()
except Failed as why:
    print("FAIL keymap_vmix: %s" % str(why)[:900])
    sys.exit(1)
