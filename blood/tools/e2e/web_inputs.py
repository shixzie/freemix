"""The Inputs page as a graphics editor uses it, each step checked at the show itself."""
import json, os
import web_cdp, web_daemon
from web_cdp import WORK, check, free_port, story, wait


def station():
    os.makedirs(os.path.join(WORK, "station"), 0o700)
    return web_daemon.Daemon(tls=os.environ["FM_WEB_SERVER"] == "daemon-tls", media=("--native-media", "--admissions", os.path.join(WORK, "station", "admissions.json")))


def run(browser, held):
    # Over HTTPS the browser needed this daemon's certificate, so it runs already.
    show = web_cdp.MADE.pop() if web_cdp.MADE else station()
    held.append(show.stop)
    rows = lambda: [(i["id"], i["name"], i["closed"]) for i in show.status()["inputs"]]
    page = browser.page(browser.context(), 1280, 900, False)
    show.enter(page, show.url + "/inputs?lang=en", "graphics")
    page.open(show.url + "/inputs?lang=en")
    first = rows()

    def after(what, true):
        wait(what, 10, lambda: true(rows()))
        wait("the page is back", 10, lambda: page.safe("document.readyState==='complete'&&!!document.getElementById('input-new')"))

    def send(where, op):
        """The button, pressed; a form in a closed disclosure is opened first."""
        page.run("(()=>{const b=document.querySelector(%s+' button[value=%s]');const d=b.closest('details');if(d)d.open=true;b.scrollIntoView({block:'center'});return 1})()" % (json.dumps(where), op))
        page.press("%s button[value=%s]" % (where, op))

    offered = lambda: page.run("[...document.querySelectorAll('#input-new option')].filter(o=>!o.disabled).map(o=>o.textContent).join('|')")
    check("bars, black and the feeds are offered, and no address or path", offered() == "Color bars|Black|Program feed|Preview feed", offered())
    page.press("#input-new input[name=name]")
    page.type("Test card")
    page.key("Enter")
    after("the new input", lambda r: len(r) == len(first) + 1)
    new = rows()[-1][0]
    check("Enter adds it at the end, with its name", rows()[-1][1:] == ("Test card", False), str(rows()[-1]))

    send("#input-%d" % new, "up")
    after("its new place", lambda r: r[-2][0] == new)
    check("it moves up one place", True)
    send("section.row", "undo")
    after("its old place", lambda r: r[-1][0] == new)
    check("undo moves it back", True)

    # An administrator admits a sender; the page may use it and has no way to admit one.
    show.cli("remote", "127.0.0.1:%d" % show.control, "source", "admit", "Truck", "network", "srt://127.0.0.1:%d" % free_port(), "retries=100")
    page.open(show.url + "/inputs?lang=en")
    check("an admitted source is offered by its name alone", "Truck" in offered() and "srt" not in page.run("document.documentElement.outerHTML").lower(), offered())
    page.run("(()=>{const s=document.querySelector('#input-%d select');s.closest('details').open=true;s.value=[...s.options].find(o=>o.textContent==='Truck').value;return 1})()" % new)
    revision = show.status()["revision"]
    page.press("#input-%d button[value=input-replace]" % new)
    wait("the replacement", 10, lambda: show.status()["revision"] > revision)
    listed = show.cli("remote", "127.0.0.1:%d" % show.control, "source", "list")
    check("the input has the admitted source and kept its name", rows()[-1][:2] == (new, "Test card"), listed.strip()[-200:])

    page.open(show.url + "/inputs?lang=en")
    send("#input-%d" % new, "input-close")
    after("it is closed", lambda r: r[-1][2])
    send("#input-%d" % new, "input-open")
    after("it is open", lambda r: not r[-1][2])
    check("it closes and opens again", True)
    air = show.status()["realized_program"]
    off = page.run("[...document.querySelectorAll('#input-%d [aria-disabled=true]')].map(b=>b.textContent+': '+b.title).join('|')" % air)
    check("the input on air cannot be closed, and the page says why", "Close input" in off and "this input is on air" in off, off)

    other = browser.page(browser.context(), 390, 844, True)
    show.enter(other, show.url + "/inputs?lang=en", "operator")
    other.open(show.url + "/inputs?lang=en")
    check("an operator is not offered any of it", other.run("document.querySelectorAll('button[value^=input-]').length") == 0)
    wide = page.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the page fits", wide[0] <= wide[1], wide)
    page.clean("graphics")
    other.clean("operator")
    return "%d inputs, %d steps at the show" % (len(rows()), 6)


web_cdp.server = station
story(run)
