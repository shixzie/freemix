"""Two paired devices on /draw of the real daemon. One draws, the other must be told."""
import statistics, time
from web_cdp import Failed, check, story, wait
from web_daemon import Daemon

MARKS = 20
QUIET = 10

# A second reader of the same stream as the page, which notes when each part arrives.
LISTEN = """(async()=>{window.heard=[];const key=document.getElementById('desk').dataset.key;
const r=await fetch('/draw/events?seat=0&version=0',{headers:{'X-FreeMix-Draw':key}});
window.kind=r.status+' '+r.headers.get('content-type');const reader=r.body.getReader(),text=new TextDecoder();
(async()=>{for(;;){const g=await reader.read();if(g.done){window.heard.push([Date.now(),'ended']);return;}
for(const l of text.decode(g.value,{stream:true}).split('\\n'))if(l.startsWith('event:'))window.heard.push([Date.now(),l.slice(6).trim()]);}})();
return window.kind})()"""

POST = """(async()=>{const key=document.getElementById('desk').dataset.key;const at=Date.now();
const r=await fetch('/draw/ink',{method:'POST',headers:{'X-FreeMix-Draw':key,'Content-Type':'application/json'},body:JSON.stringify(%s)});
return [at,r.status,await r.json()]})()"""

ASKED = "performance.getEntriesByType('resource').filter(e=>new URL(e.name).pathname==='%s').length"


def run(browser, held):
    daemon = Daemon(media=["--native-media", "--telestrator", "1"])
    held.append(daemon.stop)
    pages = []
    for _ in range(2):
        page = browser.page(browser.context())
        daemon.enter(page, daemon.url + "/operator", "graphics")
        page.open(daemon.url + "/draw")
        try:
            wait("the drawing page is ready", 10, lambda: page.safe("!!document.getElementById('desk')"))
        except Failed as why:
            raise Failed("%s; it says %r" % (why, page.safe("document.body.innerText")))
        pages.append(page)
    watcher, artist = pages
    kind = watcher.run(LISTEN)
    check("the daemon answers with an event stream", kind.startswith("200 text/event-stream"), kind)
    wait("the stream opens at once", 2, lambda: any(h[1] == "open" for h in watcher.run("window.heard")))
    _, code, joined = artist.run(POST % "{op:'join'}")
    check("the other device gets a seat", code == 200 and joined["seat"] > 0, joined)
    took = []
    for n in range(1, MARKS + 1):
        heard = len(watcher.run("window.heard"))
        at, code, got = artist.run(POST % ("{op:'ink',seat:%d,mark:%d,at:0,points:[%d,2000,6000,7000],done:true}" % (joined["seat"], n, n * 300)))
        if code != 200:
            check("mark %d is taken" % n, False, got)
        new, end = [], time.monotonic() + 2
        while not new and time.monotonic() < end:
            new = [h for h in watcher.run("window.heard")[heard:] if h[1] == "ink"]
        if not new:
            check("mark %d is heard" % n, False)
        took.append(new[0][0] - at)
    check("every mark reaches the other device through the stream", len(took) == MARKS,
          "median %d ms, slowest %d ms" % (statistics.median(took), max(took)))
    time.sleep(1)
    before = watcher.run(ASKED % "/draw/state")
    time.sleep(QUIET)
    asked = watcher.run(ASKED % "/draw/state") - before
    # With its stream the page only looks at its buttons, every 15 s. Without it, it asks every 0.35 s.
    check("the page does not poll", asked <= 2, "%d requests in %d s, polling makes about %d" % (asked, QUIET, QUIET / 0.35))
    check("the stream is still open", not any(h[1] == "ended" for h in watcher.run("window.heard")))
    return "ink heard after %d ms (median)" % statistics.median(took)


story(run)
