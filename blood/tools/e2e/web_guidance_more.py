"""Guidance and keyboard of the pages that other parts of the daemon serve over HTTPS: guest, drawing, social, viewer.

As in web_guidance_chromium.py: every control has a name and a description, Tab reaches each once, in order and seen,
`?` opens the help and Escape closes it. The social page has no scripts, so there its help opens by a link.
"""
import json, os
import web_cdp
from catalogs_layout_chromium import locales
from web_cdp import CHECKS, WORK, Failed, check, free_port, server, story, wait
from web_guidance_chromium import back, chromium, focus, help_keys, key, tree, walk

LAN = free_port()
# Explanations that must be in the language of the page.
SAID = "[...document.querySelectorAll('[aria-describedby]')].map(e=>e.title).join('\\n')"


def run(browser, held):
    show = server()
    held.append(show.stop)
    if not show.tls:
        raise Failed("these pages need the daemon over HTTPS")
    control = "127.0.0.1:%d" % show.control
    show.cli("remote", control, "guest", "open")
    page = browser.page(browser.context(), 1280, 900, False)
    if chromium(page):
        page.call("Accessibility.enable")
    page.open(show.url + "/operator?lang=en#pair=" + show.ask("pair operator")["code"])
    page.signed_in()
    # An operator shows and hides the drawing; the graphics role draws.
    artist = browser.page(browser.context(), 1280, 900, False)
    if chromium(artist):
        artist.call("Accessibility.enable")
    artist.open(show.url + "/operator?lang=en#pair=" + show.ask("pair graphics")["code"])
    artist.signed_in()
    lan = "http://127.0.0.1:%d/" % LAN
    total = 0

    def judge(name, scripted=True, page=page):
        nonlocal total
        count = tree(page, name)
        stops = walk(page, name)
        listed = help_keys(page, name) if scripted else []
        # In Firefox the last Tab in the help went on into its own bar.
        back(page)
        CHECKS[0] += 3
        total += count
        print("PASS page %s: %d focusable nodes named and described, %d tab stops in order, keys %s" % (name, count, stops, " ".join(listed) or "none"), flush=True)
        return page.run(SAID)

    said = {}
    for lang in ("en", "es", "ar"):
        invited = json.loads(show.cli("remote", control, "guest", "invite", "name:Ana " + lang, "--json"))["invitation"]["code"]
        page.open(show.url + "/guest?lang=%s#invite=%s" % (lang, invited))
        wait("the guest page asks for the name", 10, lambda: page.safe("!document.getElementById('joining').hidden"))
        judge("guest, joining (%s)" % lang)
        page.run("document.getElementById('name').value='Ana'")
        focus(page, "#join")
        key(page, "Enter")
        try:
            wait("the guest waits in the lobby", 10, lambda: page.safe("!document.getElementById('room').hidden"))
        except Failed as why:
            raise Failed("%s; the page: %s; the log: %s" % (why, page.safe("document.activeElement.id+' | '+[...document.querySelectorAll('[role=status],#status')].map(e=>e.textContent).join(' | ')"), page.logs[:4]))
        guest = judge("guest, in the lobby (%s)" % lang)
        focus(page, "#text")
        key(page, "?", 8)
        check("a question mark in a chat message opens no help (%s)" % lang, not page.run("document.getElementById('help').open"))
        focus(page, "#leave")
        key(page, "Enter")

        page.open(show.url + "/draw?lang=%s" % lang)
        wait("the drawing page has its state", 10, lambda: page.safe("!document.getElementById('show').hidden||!document.getElementById('hide').hidden"))
        draw = judge("drawing (%s)" % lang)

        artist.open(show.url + "/draw?lang=%s" % lang)
        wait("the drawing tools", 10, lambda: artist.safe("[...document.querySelectorAll('[data-tool=pen]')].some(e=>e.checkVisibility())"))
        judge("drawing, with the tools (%s)" % lang, page=artist)
        focus(artist, "[data-tool=text]")
        key(artist, "Enter")
        focus(artist, "#words")
        key(artist, "?", 8)
        check("a question mark in the words to place opens no help (%s)" % lang, not artist.run("document.getElementById('help').open"))

        page.open(show.url + "/social?lang=%s" % lang)
        wait("the social page", 10, lambda: page.safe("!!document.getElementById('help-link')"))
        social = judge("social (%s)" % lang, False)
        look = "getComputedStyle(document.getElementById('help')).display"
        before = page.run(look)
        focus(page, "#help-link")
        key(page, "Enter")
        wait("the help opens without a script", 5, lambda: page.run(look) == "block")
        tree(page, "social help")
        focus(page, "#help-close")
        key(page, "Enter")
        wait("and closes", 5, lambda: page.run(look) == "none")
        check("the help of the social page opens and closes by its links (%s)" % lang, before == "none" and not page.run("!!document.querySelector('script')"))

        page.open(lan + "?lang=" + lang)
        wait("the viewer page", 10, lambda: page.safe("!!document.getElementById('m').textContent"))
        # As it is with a PIN.
        page.run("document.getElementById('f').hidden=false")
        viewer = judge("viewer (%s)" % lang)
        said[lang] = [guest, draw, social, viewer]
    for n, name in enumerate(("guest", "drawing", "social", "viewer")):
        three = [said[lang][n] for lang in ("en", "es", "ar")]
        lines = [t.split("\n") for t in three]
        same = [a for a, b in zip(lines[0], lines[2]) if a and a == b]
        check("%s explains itself in English, Spanish and Arabic" % name, len(set(three)) == 3 and not same, "%d explanations%s" % (len(lines[0]), "; still English: %s" % same[:3] if same else ""))
    if hasattr(page, "requests"):
        # No stream is on here, and the viewer page keeps asking for it.
        other = [m for m in page.logs if m[0] == "network" and "/v1/live/session" not in m[1]]
        check("every other request is answered", not other, other[:3] or "")
        # Firefox asks for a /favicon.ico by itself, and logs that these pages allow no such picture.
        for one in (page, artist):
            one.logs[:] = [m for m in one.logs if not (m[0] == "javascript" and "/favicon.ico because it violates" in m[1])]
            one.seen[:] = [s for s in one.seen if not str(s.get("csp", "")).endswith("/favicon.ico")]
        page.clean("scripted pages", faults=True)
        artist.clean("drawing tools")
    return "%d controls on the guest, drawing, social and viewer pages in three languages" % total


if __name__ == "__main__":
    social = os.path.join(WORK, "social.json")
    with open(social, "w") as f:
        json.dump({"version": 1, "sources": [{"id": "chat", "irc": {"url": "wss://127.0.0.1:%d/" % free_port(), "channel": "#show", "nick": "freemix"}}]}, f)
    web_cdp.MORE[:] = ["--locale-dir", locales(), "--telestrator", "1", "--guest-voice", "2", "--social", social, "--live-lan-listen", "127.0.0.1:%d" % LAN]
    story(run)
