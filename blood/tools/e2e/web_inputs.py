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

    def leave():
        """Marks this document, so that `after` cannot take it for the one that follows."""
        page.run("(()=>{document.documentElement.setAttribute('data-left','1');return 1})()")

    def after(what, true):
        wait(what, 10, lambda: true(rows()))
        wait("the next page", 10, lambda: page.safe("document.readyState==='complete'&&!document.documentElement.hasAttribute('data-left')&&!!document.getElementById('input-new')"))

    def add(name):
        """A new input of the chosen source, by hand."""
        page.press("#input-new input[name=name]")
        page.type(name)
        leave()
        page.key("Enter")

    def send(where, op):
        """The button, pressed; a form in a closed disclosure is opened first."""
        page.run("(()=>{const b=document.querySelector(%s+' button[value=%s]');const d=b.closest('details');if(d)d.open=true;b.scrollIntoView({block:'center'});return 1})()" % (json.dumps(where), op))
        leave()
        page.press("%s button[value=%s]" % (where, op))

    offered = lambda: page.run("[...document.querySelectorAll('#input-new option')].filter(o=>!o.disabled).map(o=>o.textContent).join('|')")
    own = "|".join(["Color bars", "Black", "Program feed", "Preview feed"] + ["Virtual input of #%d · %s" % row[:2] for row in first])
    check("bars, black, the feeds and every input are offered, and no address or path", offered() == own, offered())
    add("Mistake")
    after("the mistaken input", lambda r: r[-1][1] == "Mistake")
    gone = rows()[-1][0]
    send("section.row", "undo")
    after("the undo", lambda r: len(r) == len(first))
    add("Test card")
    after("the new input", lambda r: len(r) == len(first) + 1)
    new = rows()[-1][0]
    check("Enter adds it at the end, with its name", rows()[-1][1:] == ("Test card", False), str(rows()[-1]))
    check("the number of the undone input is not used again", new > gone, "%d after %d" % (new, gone))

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

    # A second input of the one on air, with a look of its own.
    page.run("(()=>{const s=document.querySelector('#input-new select');s.value='input-%d';return 1})()" % air)
    add("Close-up")
    after("the virtual input", lambda r: r[-1][1] == "Close-up")
    close = rows()[-1][0]
    seen = lambda n: [i for i in show.status()["inputs"] if i["id"] == n][0]
    source = seen(air)
    check("the virtual input shows the chosen one", seen(close).get("shows") == air, seen(close).get("shows"))
    fields = {"crop-x": 10, "crop-y": 20, "crop-width": 640, "crop-height": 360, "place-x": -5, "place-y": 0, "place-width": 960, "place-height": 540,
              "opacity": 128, "effect-1": "flip", "effect-1-1": 1, "effect-1-2": 0}
    page.run("(()=>{for(const [n,v] of Object.entries(%s))document.querySelector('#input-%d [name=\"'+n+'\"]').value=v;return 1})()" % (json.dumps(fields), close))
    send("#input-%d" % close, "input-look")
    wait("the new look", 10, lambda: seen(close)["look"]["opacity"] == 128)
    look = seen(close)["look"]
    check("its crop, place, opacity and effect are saved", look["crop"] == {"x": 10, "y": 20, "width": 640, "height": 360} and look["place"] == {"x": -5, "y": 0, "width": 960, "height": 540}
          and look["effects"] == [{"name": "flip", "parameters": [1, 0]}] and look["mask"]["width"] == 0, json.dumps(look))
    check("the input it was made from is as it was", seen(air) == source)
    page.open(show.url + "/inputs?lang=en")
    kept = page.run("(()=>{const o={};for(const n of %s)o[n]=document.querySelector('#input-%d [name=\"'+n+'\"]').value;return o})()" % (json.dumps(list(fields)), close))
    check("the page shows the saved look", kept == {n: str(v) for n, v in fields.items()}, kept)
    check("only the virtual input has a look", page.run("document.querySelectorAll('button[value=input-look]').length") == 1)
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
    return "%d inputs, %d steps at the show" % (len(rows()), 9)


web_cdp.server = station
story(run)
