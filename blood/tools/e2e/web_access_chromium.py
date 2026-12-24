"""axe-core over every page the gateway serves, for each role and both languages, in a real Chromium."""
import base64, hashlib, io, json, os, tarfile, urllib.request
from web_cdp import check, server, story, wait

AXE = ("https://registry.npmjs.org/axe-core/-/axe-core-4.14.1.tgz", "FHfa+lmNjQZfJz1q8wKqIDwC6DExcHt/pkjNQb09a3NPjCKg2rhu5qb2S4r76ASyFNNtuFooJpZe37OgudVGtQ==")
LOOK = """(async()=>{const r=await axe.run(document,{resultTypes:['violations'],runOnly:['wcag2a','wcag2aa','wcag21a','wcag21aa','wcag22aa','best-practice']});
return {passes:r.passes.length,doubt:r.incomplete.map(v=>v.id),bad:r.violations.map(v=>v.id+': '+v.help+' ['+v.nodes.length+'] '+v.nodes.slice(0,2).map(n=>n.html.slice(0,160)+' '+(n.any[0]?n.any[0].message:'').slice(0,140)).join(' | '))}})()"""


def axe():
    """The tool itself, checked against its published digest and kept out of the tree."""
    keep = os.path.join(os.path.dirname(os.environ["FM_WORK"]), "axe.tgz")
    if not os.path.exists(keep):
        with urllib.request.urlopen(AXE[0], timeout=60) as r, open(keep, "wb") as f:
            f.write(r.read())
    with open(keep, "rb") as f:
        raw = f.read()
    check("axe-core is the published one", base64.b64encode(hashlib.sha512(raw).digest()).decode() == AXE[1])
    with tarfile.open(fileobj=io.BytesIO(raw)) as t:
        return t.extractfile("package/axe.min.js").read().decode()


def run(browser, held):
    probe = server()
    held.append(probe.stop)
    tool, bad, looked, doubt = axe(), {}, 0, set()

    def look(page, name):
        nonlocal looked
        page.run(tool + ";1")
        got = page.run(LOOK)
        looked += 1
        doubt.update(got["doubt"])
        for one in got["bad"]:
            bad.setdefault(one, []).append(name)

    probe.ask("cut 2")
    door = browser.page(browser.context())
    for path in ("/", "/operator", "/tally/1"):
        for lang in ("en", "es"):
            door.open(probe.url + path + "?lang=" + lang)
            look(door, "signed out %s %s" % (path, lang))
    # A refused sign-in is a page as well.
    door.sign_in_wrong(probe.url + "/operator?lang=en")
    look(door, "refused sign-in")
    paths = ["/room", "/operator", "/titles", "/titles?input=%d" % probe.title, "/mixer", "/mixer/buses", "/inputs", "/status", "/whoami", "/tally", "/tally/1", "/tally/2", "/tally/1?plain=1", "/replay", "/presenter", "/listen"]
    for role in ("viewer", "graphics", "operator"):
        page = browser.page(browser.context(), *((390, 844) if role != "operator" else (1280, 900)), role != "operator")
        probe.enter(page, probe.url + "/whoami?lang=en", role)
        for lang in ("en", "es"):
            for path in paths:
                page.open(probe.url + path + ("&" if "?" in path else "?") + "live=0&lang=" + lang)
                if path.startswith("/tally") and "plain" not in path:
                    wait("a light", 5, lambda: page.run("document.getElementById('tally').dataset.link==='live'"))
                if path == "/room":
                    wait("the control room", 10, lambda: page.run("!!document.querySelector('#room[data-link=live]')"))
                look(page, "%s %s %s" % (role, path, lang))
    for one, where in sorted(bad.items()):
        print("  axe  %s\n       on %d pages: %s" % (one, len(where), ", ".join(where[:4])))
    print("  info left for a person to judge: %s" % (", ".join(sorted(doubt)) or "nothing"))
    check("axe-core finds nothing on %d pages" % looked, not bad, "%d kinds of finding" % len(bad) if bad else "")
    return "%d pages, 3 roles, 2 languages" % looked


story(run)
