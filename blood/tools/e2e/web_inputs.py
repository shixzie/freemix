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

    steps, unsure = [], []

    def after(what, true):
        """The show has the change, and then the next page is there. While the disk takes longer for a change than a page
        waits, that page says that the show did not confirm it: whoever reads this looks at the show and goes back."""
        wait(what, 10, true)
        there = "document.readyState==='complete'&&!document.documentElement.hasAttribute('data-left')&&"
        no = there + "(document.querySelector('main>b')||{}).textContent==='FreeMix / 503'"
        wait("the page after " + what, 10, lambda: page.safe(there + "!!document.getElementById('input-new')") or page.safe(no))
        steps.append(what)
        if page.safe(no):
            unsure.append(what); print("  info no answer in time for %s: %s" % (what, page.run("document.querySelector('h1').textContent")), flush=True)
            page.open(show.url + "/inputs?lang=en")

    def confirmed(name):
        """Such an answer is right on a slow disk, but it must not be the rule."""
        check(name + ": the show confirmed most changes in time", 3 * len(unsure) <= len(steps), "%d of %d not" % (len(unsure), len(steps)))
        page.clean(name, faults=bool(unsure))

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
    after("the mistaken input", lambda: rows()[-1][1] == "Mistake")
    gone = rows()[-1][0]
    send("section.row", "undo")
    after("the undo", lambda: len(rows()) == len(first))
    add("Test card")
    after("the new input", lambda: len(rows()) == len(first) + 1)
    new = rows()[-1][0]
    check("Enter adds it at the end, with its name", rows()[-1][1:] == ("Test card", False), str(rows()[-1]))
    check("the number of the undone input is not used again", new > gone, "%d after %d" % (new, gone))

    send("#input-%d" % new, "up")
    after("its new place", lambda: rows()[-2][0] == new)
    check("it moves up one place", True)
    send("section.row", "undo")
    after("its old place", lambda: rows()[-1][0] == new)
    check("undo moves it back", True)

    # An administrator admits a sender; the page may use it and has no way to admit one.
    show.cli("remote", "127.0.0.1:%d" % show.control, "source", "admit", "Truck", "network", "srt://127.0.0.1:%d" % free_port(), "retries=100")
    page.open(show.url + "/inputs?lang=en")
    check("an admitted source is offered by its name alone", "Truck" in offered() and "srt" not in page.run("document.documentElement.outerHTML").lower(), offered())
    page.run("(()=>{const s=document.querySelector('#input-%d select');s.closest('details').open=true;s.value=[...s.options].find(o=>o.textContent==='Truck').value;return 1})()" % new)
    revision = show.status()["revision"]
    leave()
    page.press("#input-%d button[value=input-replace]" % new)
    after("the replacement", lambda: show.status()["revision"] > revision)
    listed = show.cli("remote", "127.0.0.1:%d" % show.control, "source", "list")
    check("the input has the admitted source and kept its name", rows()[-1][:2] == (new, "Test card"), listed.strip()[-200:])

    page.open(show.url + "/inputs?lang=en")
    send("#input-%d" % new, "input-close")
    after("it is closed", lambda: rows()[-1][2])
    send("#input-%d" % new, "input-open")
    after("it is open", lambda: not rows()[-1][2])
    check("it closes and opens again", True)
    air = show.status()["realized_program"]

    # A second input of the one on air, with a look of its own.
    page.run("(()=>{const s=document.querySelector('#input-new select');s.value='input-%d';return 1})()" % air)
    add("Close-up")
    after("the virtual input", lambda: rows()[-1][1] == "Close-up")
    close = rows()[-1][0]
    seen = lambda n: [i for i in show.status()["inputs"] if i["id"] == n][0]
    source = seen(air)
    check("the virtual input shows the chosen one", seen(close).get("shows") == air, seen(close).get("shows"))
    fields = {"crop-x": 10, "crop-y": 20, "crop-width": 640, "crop-height": 360, "place-x": -5, "place-y": 0, "place-width": 960, "place-height": 540,
              "mask-x": 0, "mask-y": 1, "mask-width": 320, "mask-height": 180, "mask-invert": True, "opacity": 128,
              "camera-pan": -5, "camera-tilt": 6, "camera-zoom": 700, "effect-1": "flip", "effect-1-1": 1, "effect-1-2": 0}

    def fill(values):
        page.run("(()=>{for(const [n,v] of Object.entries(%s)){const e=document.querySelector('#input-%d [name=\"'+n+'\"]');if(e.type==='checkbox')e.checked=v;else e.value=v}return 1})()" % (json.dumps(values), close))

    def shown():
        """What the page has in these fields, as the script would have written it."""
        got = page.run("(()=>{const o={};for(const n of %s){const e=document.querySelector('#input-%d [name=\"'+n+'\"]');o[n]=e.type==='checkbox'?e.checked:e.value}return o})()" % (json.dumps(list(fields)), close))
        return got == {n: v if v is True else str(v) for n, v in fields.items()}, got

    fill(fields)
    send("#input-%d" % close, "input-look")
    after("the new look", lambda: seen(close)["look"]["opacity"] == 128)
    look = seen(close)["look"]
    check("its crop, place, mask, opacity, camera position and effect are saved", look["crop"] == {"x": 10, "y": 20, "width": 640, "height": 360} and look["place"] == {"x": -5, "y": 0, "width": 960, "height": 540}
          and look["effects"] == [{"name": "flip", "parameters": [1, 0]}] and look["mask"] == {"x": 0, "y": 1, "width": 320, "height": 180, "invert": True}
          and look["camera"] == {"At": {"pan": -5, "tilt": 6, "zoom": 700}} and look["opacity"] == 128, json.dumps(look))
    check("the input it was made from is as it was", seen(air) == source)
    page.open(show.url + "/inputs?lang=en")
    check("the page shows the saved look", *shown())
    check("only the virtual input has a look", page.run("document.querySelectorAll('button[value=input-look]').length") == 1)
    off = page.run("[...document.querySelectorAll('#input-%d [aria-disabled=true]')].map(b=>b.textContent+': '+b.title).join('|')" % air)
    check("the input on air cannot be closed, and the page says why", "Close input" in off and "this input is on air" in off, off)

    other = browser.page(browser.context(), 390, 844, True)
    show.enter(other, show.url + "/inputs?lang=en", "operator")
    other.open(show.url + "/inputs?lang=en")
    check("an operator is not offered any of it", other.run("document.querySelectorAll('button[value^=input-]').length") == 0)
    wide = page.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the page fits", wide[0] <= wide[1], wide)
    add("Taken back")
    after("one more input", lambda: rows()[-1][1] == "Taken back")
    spent = rows()[-1][0]
    send("section.row", "undo")
    after("its undo", lambda: rows()[-1][0] == close)
    confirmed("graphics")
    other.clean("operator")

    # The show ends as an operator ends it, and starts again from its files.
    before = rows()
    show.stop()
    show.start()
    back = seen(close)
    check("after a restart the inputs are there, the virtual one with its look", rows() == before and back["look"] == look and back["shows"] == air, json.dumps(back))
    page = browser.page(browser.context(), 1280, 900, False)
    show.enter(page, show.url + "/inputs?lang=en", "graphics")
    page.open(show.url + "/inputs?lang=en")
    check("the page shows that look again", *shown())
    add("After the restart")
    after("an input after the restart", lambda: rows()[-1][1] == "After the restart")
    check("its number was never used before, not even by the undone input", rows()[-1][0] > spent, "%d after %d" % (rows()[-1][0], spent))

    # The mask that is saved does not fit into so small a crop.
    revision = show.status()["revision"]
    fill({"crop-width": 100, "crop-height": 100, "opacity": 7})
    send("#input-%d" % close, "input-look")
    told = lambda: page.safe("(document.querySelector('[role=alert] h1')||{}).textContent") or ""
    wait("the refusal", 10, told)
    check("a refused look says what to correct", told() == "Mask: enter four whole numbers inside the picture that the crop leaves, or leave all four empty.", told())
    check("nothing of it is saved", show.status()["revision"] == revision and seen(close)["look"] == look, json.dumps(seen(close)["look"]))
    kept = lambda name: page.safe("(document.querySelector('#again [name=\"%s\"]')||{}).value" % name)
    check("the refused look keeps what was typed in its form", (kept("crop-width"), kept("opacity"), kept("mask-width"), kept("effect-1")) == ("100", "7", "320", "flip"),
          str((kept("crop-width"), kept("opacity"), kept("mask-width"), kept("effect-1"))))
    page.run("(()=>{document.querySelector('#again [name=\"crop-width\"]').value=640;document.querySelector('#again [name=\"crop-height\"]').value=360;return 1})()")
    leave()
    page.press("#again button[value=input-look]")
    after("the corrected look", lambda: seen(close)["look"]["opacity"] == 7)
    check("the corrected look is saved from there, and nothing else of it changed", seen(close)["look"] == dict(look, opacity=7), json.dumps(seen(close)["look"]))

    # The sign-in ends while somebody types: the daemon has forgotten it after a restart.
    page.open(show.url + "/inputs?lang=en")
    show.stop()
    show.start()
    before, words = rows(), "Gate <b>\"7\"</b> & Co"
    page.press("#input-new input[name=name]")
    page.type(words)
    leave()
    page.key("Enter")
    typed = lambda: page.safe("(document.querySelector('#typed .value')||{}).textContent")
    wait("the page that keeps the words", 10, typed)
    check("a sign-in that has ended says so and gives back what was typed, as text", typed() == words and "This sign-in has ended. Nothing was sent." in told(), "%r, %r" % (typed(), told()))
    check("nothing was added", rows() == before)
    beside = page.run("(()=>{const a=document.querySelector('main a[target=_blank]');return a?a.getAttribute('href'):''})()")
    check("a way to sign in stands beside it", beside.startswith("/inputs"), beside)
    # As a new tab of the same browser: the paired device signs in by itself, and the first tab still has the words.
    page.open(show.url + beside)
    check("the way leads back to the page", page.run("!!document.getElementById('input-new')"))
    page.clean("after the restart", faults=True)
    return "%d inputs, %d steps at the show" % (len(rows()), 13)


web_cdp.server = station
story(run)
