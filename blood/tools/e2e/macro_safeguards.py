"""One run of macro_safeguards.sh, as a user that owns nothing. Which safeguard stops a macro that starts "on open"?

The deck writes a file as soon as it is opened. It is opened in two ways, each with one safeguard at a time:
  convert   soffice --headless --convert-to, as freemixd does it
  window    a running office opens it as a document of its own and asks its settings about macros
The settings come from freemixd's own source, so a setting that is dropped there is dropped here.
"""
import os, re, subprocess, sys, time

import presentation_decks as decks

RUN = os.environ["RUN"]
SOURCE = open("pkgs/presentations/render_tools.blood", encoding="utf-8").read()
MACROS = ("DisableMacrosExecution", "MacroSecurityLevel")


def fail(why): print("FAIL " + why); raise SystemExit(1)


def product():
    body = SOURCE[SOURCE.index("pub fn office_settings()"):]; body = body[:body.index("\n}\n")]; out = []
    for path, props in re.findall(r'\("(org\.openoffice[^"]+)", \[(.*?)\]\),', body, re.S): out += [(path, name, value) for name, value in re.findall(r'\("(\w+)", "([^"]*)"\)', props)]
    if not all(any(row[1] == name for row in out) for name in MACROS): fail("freemixd's settings have no %s" % " or no ".join(MACROS))
    return out


def profile(folder, rows):
    os.makedirs(folder + "/user")
    with open(folder + "/user/registrymodifications.xcu", "w") as f:
        f.write('<?xml version="1.0" encoding="UTF-8"?>\n<oor:items xmlns:oor="http://openoffice.org/2001/registry" xmlns:xs="http://www.w3.org/2001/XMLSchema" xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">\n')
        for path, name, value in rows: f.write('<item oor:path="/%s"><prop oor:name="%s" oor:op="fuse"><value>%s</value></prop></item>\n' % (path, name, value))
        f.write("</oor:items>\n")


def ran(mark, wait):
    end = time.monotonic() + wait
    while time.monotonic() < end and not os.path.exists(mark): time.sleep(0.1)
    if not os.path.exists(mark): return False
    os.remove(mark); return True


def convert(folder, deck, mark):
    subprocess.run(["soffice", "-env:UserInstallation=file://" + folder, "--headless", "--nologo", "--nodefault", "--nolockcheck", "--nofirststartwizard", "--convert-to", "pdf", "--outdir", folder, deck],
        stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL, timeout=90, check=True)
    if not os.path.exists(folder + "/macro.pdf"): fail("the deck was not converted")
    return ran(mark, 0.5)


def window(folder, deck, mark):
    office = decks.Office(folder + "-home", profile="file://" + folder)
    try:
        # 3: whatever the settings say. The product gives no mode at all.
        doc = office.desk.loadComponentFromURL("file://" + deck, "_blank", 0, office.props(MacroExecutionMode=3))
        got = ran(mark, 5); doc.close(True); return got
    finally: office.close()


ours = product(); mark, deck = RUN + "/pwned", RUN + "/macro.odp"
office = decks.Office(RUN + "/maker")
try: office.macro_deck(deck, mark)
finally: office.close()
rest = [r for r in ours if r[1] not in MACROS]
level = lambda n: ("org.openoffice.Office.Common/Security/Scripting", "MacroSecurityLevel", str(n))
off = next(r for r in ours if r[1] == "DisableMacrosExecution")
cases = [
    ("nothing: macros allowed", [level(0)]),
    ("LibreOffice's own settings", []),
    ("only DisableMacrosExecution, level low", [level(0), off]),
    ("only MacroSecurityLevel %s" % next(r[2] for r in ours if r[1] == "MacroSecurityLevel"), [r for r in ours if r[1] == "MacroSecurityLevel"]),
    ("freemixd's settings without those two, level low", rest + [level(0)]),
    ("freemixd's settings", ours),
]
table = {}
for i, (name, rows) in enumerate(cases):
    for way in (convert, window):
        folder = "%s/p%d-%s" % (RUN, i, way.__name__); profile(folder, rows); table[name, way.__name__] = way(folder, deck, mark)
    print("  %-52s convert: %-9s window: %s" % (name, *("MACRO RAN" if table[name, w] else "no macro" for w in ("convert", "window"))), flush=True)
if not table[cases[0][0], "window"]: fail("the macro does not run even where it is allowed, so nothing here proves anything")
for name in (cases[2][0], cases[3][0], cases[5][0]):
    if table[name, "convert"] or table[name, "window"]: fail("a macro ran with: " + name)
if not table[cases[4][0], "window"]: fail("something else than the two macro settings stops the macro in a window; say what it is")
print("PASS each of %s and %s stops the macro alone, in a window too. A conversion with macros allowed %s it." % (*MACROS, "runs" if table[cases[0][0], "convert"] else "does not run"))
