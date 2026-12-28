"""axe-core over every page the gateway serves, for each role and both languages, in a real Chromium."""
from web_axe import LOOK, axe
from web_cdp import check, server, story, wait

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
    paths = ["/room", "/operator", "/titles", "/titles?input=%d" % probe.title, "/mixer", "/mixer/buses", "/inputs", "/status", "/whoami", "/tally", "/tally/1", "/tally/2", "/tally/1?plain=1", "/replay", "/presenter", "/listen", "/guests", "/clocks"]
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
