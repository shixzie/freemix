"""The guest, drawing, social and viewer pages of the real daemon over HTTPS, in Arabic, in long words and in English.

They are served by other parts of the daemon than the operator's pages. What waits for a guest, a stream or a tool is
shown all at once: that is more than a person ever sees together, and nothing of it may leave the screen.
"""
import json, os
import web_cdp
from catalogs_layout_chromium import SPILL, faults_of, join, locales
from web_cdp import WORK, Failed, check, free_port, server, story, wait

GUEST = "Ana <b> عربي 4K"
ALL = "document.querySelectorAll('[hidden]').forEach(e=>{e.hidden=false});document.querySelectorAll('details').forEach(d=>{d.open=true})"
LAN = free_port()


def run(browser, held):
    show = server()
    held.append(show.stop)
    if not show.tls:
        raise Failed("these pages need the daemon over HTTPS")
    show.cli("remote", "127.0.0.1:%d" % show.control, "guest", "open")
    invited = json.loads(show.cli("remote", "127.0.0.1:%d" % show.control, "guest", "invite", "name:" + GUEST, "--json"))["invitation"]["code"]
    page = browser.page(browser.context(), 390, 844)
    page.open(show.url + "/operator?lang=en#pair=" + show.ask("pair operator")["code"])
    page.signed_in()
    # Each page, and what proves that it is that page and not a refusal.
    pages = [("/guest", show.url, "#invite=" + invited, "!!document.getElementById('micon')"),
             ("/draw", show.url, "", "!!document.getElementById('desk')"),
             ("/social", show.url, "", "!!document.querySelector('h1')&&!document.querySelector('form#pair')"),
             ("viewer /", "http://127.0.0.1:%d" % LAN, "", "!!document.querySelector('video')")]
    seen, faults, told, wide = {}, [], {}, set()
    for width in (1280, 390, 320):
        page.resize(width, 844, width < 1000)
        for name, base, more, proof in pages:
            path = name.split()[-1]
            for lang in ("en", "ar", "de"):
                page.open(base + join(path, lang) + more)
                try:
                    wait(name, 8, lambda: page.safe(proof))
                except Failed:
                    raise Failed("%s in %s is not there: %r" % (name, lang, page.safe("document.body.innerText.slice(0,300)")))
                wide.add(page.run("document.documentElement.clientWidth"))
                for state in ("", ", all shown"):
                    if state:
                        page.run("(()=>{%s})()" % ALL)
                    at = "%s in %s at %d px%s" % (name, lang, page.run("document.documentElement.clientWidth"), state)
                    if page.run("document.documentElement.lang") != lang:
                        faults.append("%s: the page is in %s" % (at, page.run("document.documentElement.lang")))
                    if lang == "de":
                        spill = page.run(SPILL)
                        if spill:
                            faults.append("%s: leaves the screen: %s" % (at, spill))
                    else:
                        faults += faults_of(page, at, [GUEST], seen)
                    told.setdefault((name, lang), page.run("document.body.innerText"))
    if faults:
        raise Failed("%d faults:\n    %s" % (len(faults), "\n    ".join(faults[:40])))
    for name, _, _, _ in pages:
        words = [told[(name, lang)] for lang in ("en", "ar", "de")]
        check("%s speaks each language" % name, len(set(words)) == 3 and any("\u0600" <= c <= "\u06ff" for c in words[1]), "%d letters in Arabic" % len(words[1]))
    check("every row and text runs from the reader's side", seen["order"] > 60 and seen["starts"] > 60, "%d pairs of boxes, %d texts" % (seen["order"], seen["starts"]))
    check("nothing leaves the screen, also with everything shown and with long words", True, "%d pages, inner widths %s px" % (len(pages), sorted(wide)))
    return "guest, drawing, social and viewer pages in three languages"


if __name__ == "__main__":
    social = os.path.join(WORK, "social.json")
    with open(social, "w") as f:
        json.dump({"version": 1, "sources": [{"id": "chat", "irc": {"url": "wss://127.0.0.1:%d/" % free_port(), "channel": "#show", "nick": "freemix"}}]}, f)
    web_cdp.MORE[:] = ["--locale-dir", locales(), "--telestrator", "1", "--guest-voice", "2", "--social", social, "--live-lan-listen", "127.0.0.1:%d" % LAN]
    story(run)
