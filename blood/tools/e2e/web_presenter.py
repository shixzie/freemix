"""The presenter's page in a real browser: slide, next slide, notes, clock and turning, each checked at the show itself."""
import json, os, statistics, time
import presentation_decks as decks
import web_daemon
from web_cdp import WORK, check, story, wait

SHOWN = [decks.SLIDES[i] for i in (0, 1, 2, 3, 5)]  # the fifth slide is hidden


def deck_page(show):
    return json.loads(show.cli("remote", "127.0.0.1:%d" % show.control, "page", "40", "show", "--json", key="operator"))


def remote(page, name):
    """A key of a presenter remote."""
    more = {"key": name, "code": name, "windowsVirtualKeyCode": {"PageUp": 33, "PageDown": 34}[name]}
    page.call("Input.dispatchKeyEvent", dict(more, type="rawKeyDown"))
    page.call("Input.dispatchKeyEvent", dict(more, type="keyUp"))


def text(page, id):
    return page.run("document.getElementById(%s).textContent" % json.dumps(id))


# Mean colour of a corner of the picture: every slide has a background of its own.
CORNER = "(id=>{const c=document.getElementById(id);if(c.hidden)return null;const k=document.createElement('canvas');k.width=c.width;k.height=c.height;const x=k.getContext('2d',{willReadFrequently:true});x.drawImage(c,0,0);return [...x.getImageData(2,c.height-4,1,1).data].slice(0,3)})('%s')"
BACK = [(255, 246, 225), (225, 240, 255), (238, 255, 235), (255, 232, 238), (245, 235, 255)]


def shows(page, id, at):
    got = page.run(CORNER % id)
    return got is not None and max(abs(a - b) for a, b in zip(got, BACK[at])) <= 4


def large(page, id):
    """The natural size of a picture that is on the page, once it is more than a thumbnail."""
    got = page.run("(c=>c.hidden?null:[c.width,c.height])(document.getElementById(%s))" % json.dumps(id))
    return got if got and got[0] > 128 else None


def enter(show, browser, role, width=1366, height=900, phone=False):
    page = browser.page(browser.context(), width, height, phone)
    show.enter(page, show.url + "/presenter?lang=en", role)
    page.open(show.url + "/presenter?lang=en")
    wait("the page is live", 20, lambda: page.safe("!!document.querySelector('#slides[data-link=live]')"))
    return page


def at(page, number, what, seconds=5):
    return wait(what, seconds, lambda: page.run("document.getElementById('slides').dataset.page") == str(number), step=0.01)[1]


def run(browser, held):
    path = os.path.join(WORK, "talk.pptx")
    decks.make_pptx(path, 1)
    show = web_daemon.Daemon(media=("--native-media", "--presentation", "40=" + path))
    held.append(show.stop)
    show.ask("cut 40")
    page = enter(show, browser, "operator")

    print("what it shows")
    options = page.run("[...document.querySelectorAll('#deck option')].map(o=>o.value).join()")
    check("only the deck is offered", options == "40", options)
    at(page, 1, "the first slide", 20)
    check("title, next title and notes are the deck's", (text(page, "title"), text(page, "next"), text(page, "notes")) == (SHOWN[0][0], SHOWN[1][0], SHOWN[0][1]), text(page, "notes"))
    wait("both pictures", 20, lambda: shows(page, "now", 0) and shows(page, "after", 1))
    check("the pictures are this slide and the next one", True)
    size = wait("the next slide's larger picture", 20, lambda: large(page, "after") and large(page, "now") and large(page, "after"))[0]
    check("the next slide's picture is large enough to read, and still that slide", 128 < size[0] <= 960 and 72 < size[1] <= 540 and shows(page, "after", 1), size)
    raw = page.run("fetch('/presenter/picture?input=40&page=1',{credentials:'same-origin'}).then(async r=>{const b=await createImageBitmap(await r.blob());return [r.status,r.headers.get('content-type'),b.width,b.height]})")
    check("one answer holds all of it", raw == [200, "image/png"] + size, raw)
    check("the clock waits for the first turn", "first turn" in text(page, "clock"), text(page, "clock"))
    off = page.run("[...document.querySelectorAll('#slides [aria-disabled=true]')].map(b=>b.dataset.op).join()")
    check("there is nothing before the first slide", off == "back,first", off)

    print("turning")
    took = []
    for n, (way, act) in enumerate([("the button", lambda: page.press("[data-op=next]")), ("Page Down of a remote", lambda: remote(page, "PageDown"))]):
        start = time.monotonic()
        act()
        at(page, n + 2, "%s turns to slide %d" % (way, n + 2))
        took.append((time.monotonic() - start) * 1000)
        check("%s turns the show" % way, deck_page(show)["on_air"] == n + 2 and text(page, "notes") == (SHOWN[n + 1][1] or "No notes for this slide."))
        wait("the pictures follow", 10, lambda: shows(page, "now", n + 1) and shows(page, "after", n + 2))
        wait("the larger ones follow too", 20, lambda: large(page, "now") and large(page, "after") and shows(page, "after", n + 2))
    remote(page, "PageUp")
    at(page, 2, "Page Up goes back")
    check("Page Up goes back one slide", deck_page(show)["on_air"] == 2)
    show.cli("remote", "127.0.0.1:%d" % show.control, "page", "40", "4", key="operator")
    at(page, 4, "a turn from elsewhere")
    check("a turn from the command line is followed, Arabic notes too", (text(page, "title"), text(page, "notes")) == SHOWN[3], text(page, "notes"))
    page.run("document.getElementById('page').focus()")
    page.type("5")
    remote(page, "PageDown")
    page.key("Enter")
    at(page, 5, "a typed number")
    check("a number and Enter go to that slide; Page Down in the field does nothing", deck_page(show)["on_air"] == 5 and text(page, "next") == "The end")
    page.run("document.activeElement.blur()")
    remote(page, "PageDown")
    wait("the reason", 3, lambda: text(page, "say") == "This is the last slide.")
    check("after the last slide the page says so and turns nothing", deck_page(show)["on_air"] == 5)

    print("the clock")
    page.press("[data-op=clock]")
    wait("it starts again", 3, lambda: "Elapsed 0:0" in text(page, "clock"))
    first = text(page, "clock")
    wait("it runs", 5, lambda: text(page, "clock") not in ("", first))
    check("the clock can be started again and runs", True, text(page, "clock"))

    print("no connection")
    page.run("window.realFetch=window.fetch,window.fetch=()=>Promise.reject(new Error('test'))")
    wait("the page says so", 6, lambda: text(page, "link") == "No connection")
    page.press("[data-op=back]")
    wait("nothing is sent", 3, lambda: "Nothing was sent" in text(page, "say"))
    page.run("window.fetch=window.realFetch,1")
    wait("it returns", 6, lambda: text(page, "link") == "Live")
    check("without a connection nothing is sent, and it returns by itself", deck_page(show)["on_air"] == 5)

    print("a viewer")
    other = enter(show, browser, "viewer", 390, 844, True)
    seen = other.run("document.getElementById('slides').textContent")
    other.press("[data-op=back]")
    wait("why", 3, lambda: "operator" in text(other, "say"))
    # The page's own code and words are not what it shows.
    check("a viewer sees no title and no notes, and is told why", not any(t in seen for t, _ in SHOWN) and deck_page(show)["on_air"] == 5, text(other, "say"))
    wide = other.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the page fits a phone", wide[0] <= wide[1], wide)
    other.clean("viewer")

    page.picture(os.path.join(WORK, "presenter.jpg"))
    page.clean("operator")
    return "a turn is on the page after %.0f ms, worst %.0f ms" % (statistics.median(took), max(took))


story(run)
