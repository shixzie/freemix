"""Smoke test of pairing and the operator pages in a real Chromium."""
import time
from web_cdp import check, server, story, wait
from web_guides import project_guides


def run(browser, held):
    probe = server()
    held.append(lambda: probe.stop())
    probe.ask("cut 2")
    probe.ask("cut 1")
    probe.ask("preview 2")
    page = browser.page(browser.context())

    print("pairing by hand")
    offer = probe.ask("pair operator")
    code = offer["code"]
    page.open(probe.url + "/operator?lang=en")
    page.press("form#pair input[name=code]")
    page.type(offer.get("typed", code))
    page.press("form#pair button")
    wait("the operator page", 10, lambda: page.safe("!!document.querySelector('button[value=cut]')"))
    check("a typed code pairs the phone", True)
    second = browser.page(browser.context())
    second.open(probe.url + "/operator?lang=en#pair=" + code)
    wait("a used code is refused", 10, lambda: "used or has expired" in (second.safe("document.body.innerText") or ""))
    check("a used code is refused in words", True)
    second.clean("used code", faults=True)

    project_guides(page, probe)
    print("the primary action")
    before = probe.ask("state")
    check("Camera 1 is on Program", before["program"] == 1 and before["preview"] == 2)
    page.press("button[value=cut]")
    wait("the show cuts", 5, lambda: probe.ask("state")["program"] == 2)
    wait("the page confirms", 5, lambda: page.safe("document.querySelector('.note[role=status]').textContent==='Done.'"))
    check("Cut on the page cuts the show", True)

    print("every page")
    for path in ("/operator", "/titles", "/titles?input=%d" % probe.title, "/mixer", "/mixer/buses", "/inputs", "/status", "/whoami", "/tally", "/replay"):
        page.responses.clear()
        page.open(probe.url + path + ("&" if "?" in path else "?") + "lang=en&live=0")
        got = page.run("[document.querySelector('h1').textContent,document.documentElement.scrollWidth,innerWidth,document.contentType]")
        status = [r["status"] for u, r in page.responses.items() if path.split("?")[0] in u][0]
        check("%s loads and fits a phone" % path, status == 200 and got[1] <= got[2] and got[3] == "text/html", "%r, %d of %d px" % (got[0], got[1], got[2]))
    page.clean("operator pages")

    print("signing out")
    page.press("form[action^='/logout'] button")
    wait("the sign-in page", 5, lambda: page.safe("!!document.querySelector('form#pair')"))
    page.open(probe.url + "/operator?lang=en")
    check("signing out holds after another visit", page.run("!document.querySelector('button[value=cut]')"))
    page.clean("signed out")
    return "pairing, Cut and 10 pages"


story(run)
