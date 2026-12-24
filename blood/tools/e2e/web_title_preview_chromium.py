"""The title editor's picture of its unsaved draft, in a real Chromium."""
import json, time
from web_cdp import Failed, check, server, story, wait

ASKS, WINDOW = 40, 10.0     # MAX_WEB_PREVIEW_ASKS per WEB_PREVIEW_WINDOW_MS
PAUSE = 0.5                 # the editor asks once typing has paused this long
FIELD = "form[action^='/titles/action'] textarea"

# The picture as the page shows it, read back through a canvas.
PIXELS = """(async()=>{const i=document.getElementById('preview-image');if(!i||i.hidden||!i.complete||!i.naturalWidth||i.classList.contains('old'))return null;
const c=document.createElement('canvas');c.width=i.naturalWidth;c.height=i.naturalHeight;const g=c.getContext('2d');g.drawImage(i,0,0);
const d=g.getImageData(0,0,c.width,c.height).data;const seen=new Set();for(let n=0;n<d.length;n+=4)seen.add(d[n]<<16|d[n+1]<<8|d[n+2]);
const h=[...new Uint8Array(await crypto.subtle.digest('SHA-256',d))].map(b=>b.toString(16).padStart(2,'0')).join('');
return {width:c.width,height:c.height,colors:seen.size,hash:h,src:i.getAttribute('src'),box:i.getBoundingClientRect().width,note:document.getElementById('preview-note').textContent}})()"""


def asks(page, since=0.0):
    return [t for t, method, url in page.requests if method == "POST" and "/titles/preview?" in url and t >= since]


def drawn(page, old, name, seconds=15):
    try:
        got, took = wait(name, seconds, lambda: (lambda p: p if p and p["src"] != old else None)(page.run(PIXELS)))
    except Failed as why:
        raise Failed("%s; the note says %r" % (why, page.run("document.getElementById('preview-note').textContent")))
    return got, took


def write(page, text, gap=0.0):
    page.press(FIELD)
    page.run("document.querySelector(\"%s\").select()" % FIELD)
    page.type(text, gap)
    if page.run("document.querySelector(\"%s\").value" % FIELD) != text:
        raise Failed("the field did not take the keys")


def editor(browser, probe, url, phone=True):
    page = browser.page(browser.context(), 390 if phone else 1280, 844 if phone else 900, phone)
    probe.enter(page, url, "graphics")
    page.open(url)
    return page


def run(browser, held):
    probe = server()
    held.append(lambda: probe.stop())
    url = probe.url + "/titles?input=%d&lang=en" % probe.title
    probe.ask("cut 2")
    before = probe.ask("state")["revision"]

    print("a draft on a phone")
    page = editor(browser, probe, url)
    check("the editor offers a preview", page.run("!document.getElementById('preview').hidden&&document.getElementById('preview-image').hidden"))
    saved = page.run("document.querySelector(\"%s\").value" % FIELD)
    write(page, "Maria")
    first, took = drawn(page, None, "a picture of the draft")
    check("a decodable picture appears by itself", first["width"] <= 640 and first["height"] <= 360, "%dx%d after %.2f s, %r" % (first["width"], first["height"], took, first["note"]))
    check("it is not one flat color", first["colors"] > 2, "%d colors" % first["colors"])
    check("it fits the phone", 0 < first["box"] <= 390 and page.run("document.documentElement.scrollWidth<=innerWidth"))
    answer = [r for u, r in page.responses.items() if "/titles/preview/image" in u][-1]
    heads = {k.lower(): v for k, v in answer["headers"].items()}
    check("it is a PNG that is not stored", answer["mimeType"] == "image/png" and "no-store" in heads.get("cache-control", ""), heads.get("cache-control"))
    write(page, "Mario")
    second, _ = drawn(page, first["src"], "a picture of the next draft")
    check("other text gives another picture", second["hash"] != first["hash"])

    print("rapid typing")
    text = "The quick brown fox jumps over the dog"
    start, count = time.monotonic(), len(asks(page))
    write(page, text, 0.05)
    typed = time.monotonic() - start
    last, _ = drawn(page, second["src"], "a picture after rapid typing")
    time.sleep(1)
    sent = len(asks(page)) - count
    check("rapid typing asks once it pauses, not once a key", 1 <= sent <= typed / PAUSE + 1, "%d requests for %d keys in %.1f s" % (sent, len(text), typed))
    other = editor(browser, probe, url, False)
    write(other, text)
    same, _ = drawn(other, None, "the same text in another browser")
    last = page.run(PIXELS)
    check("the last picture is that of the last text", last and same["hash"] == last["hash"])

    print("slow and stubborn")
    start, count = time.monotonic(), len(asks(page))
    page.press(FIELD)
    for n in range(12):
        page.type(str(n % 10))
        time.sleep(PAUSE + 0.12)
    sent = len(asks(page)) - count
    check("a pause after each key still stays within the limit", 2 <= sent <= ASKS * (time.monotonic() - start) / WINDOW + 1, "%d requests in %.1f s" % (sent, time.monotonic() - start))
    page.clean("editing")
    drawn_before = probe.ask("state")["drawn"]
    for _ in range(ASKS + 15):
        page.run("document.getElementById('preview-now').click()")
        time.sleep(0.04)
    wait("the page says that it asks too often", 5, lambda: "Too many previews" in page.run("document.getElementById('preview-note').textContent"))
    check("too many requests are refused with words", True, page.run("document.getElementById('preview-note').textContent"))
    check("no old picture stays on screen then", page.run("document.getElementById('preview-image').hidden"))
    if drawn_before is not None:
        made = probe.ask("state")["drawn"] - drawn_before
        check("most of a flood is never drawn", made <= ASKS / 2, "%d drawings" % made)
    time.sleep(WINDOW)
    page.press("#preview-now")
    drawn(page, last["src"], "a picture once the limit has passed")
    check("previews work again after the limit", True)
    page.clean("flooding", faults=True)

    print("other roles and the show")
    viewer = browser.page(browser.context())
    viewer.sign_in(url, probe.hello["viewer"])
    viewer.open(url)
    check("a viewer gets neither fields nor a preview", viewer.run("!document.getElementById('preview')&&!document.querySelector('textarea')&&!document.querySelector('img')"),
          viewer.run("document.querySelector('main').innerText.replace(/\\s+/g,' ').slice(0,90)"))
    viewer.clean("viewer")
    form = json.dumps(page.run("[...new FormData(document.querySelector(\"form[action^='/titles/action']\"))]"))
    viewer.responses.clear()
    viewer.run("""(()=>{const key=document.querySelector("form[action^='/logout'] input[name=csrf]").value,f=document.createElement('form');
      f.method='post';f.action='/titles/preview?input=%d';
      for(const [k,v] of %s){const i=document.createElement('input');i.name=k;i.value=k==='csrf'?key:v;f.append(i);}document.body.append(f);f.submit();})()""" % (probe.title, form))
    status = wait("the forged request is answered", 5, lambda: [r["status"] for u, r in viewer.responses.items() if "/titles/preview?" in u])[0]
    check("a viewer that sends an editor's form anyway is refused", status == [403], status)
    operator = browser.page(browser.context())
    operator.sign_in(url, probe.hello["operator"])
    operator.open(url)
    check("an operator may take the title but gets no preview", operator.run("!document.getElementById('preview')&&!!document.querySelector(\"button[value='title-take']\")"))
    operator.clean("operator")
    after = probe.ask("state")
    check("nothing was submitted to the show", after["revision"] == before, "revision %d before and after" % before)
    fresh = page
    fresh.open(url)
    check("the title still has its saved text", fresh.run("document.querySelector(\"%s\").value" % FIELD) == saved, repr(saved))
    # The same check must notice a real change.
    write(fresh, "Eva")
    fresh.press("button[value='title-save']")
    wait("the saved title", 5, lambda: (fresh.safe("document.querySelector(\"%s\").value+location.search" % FIELD) or "").startswith("Eva?") and "done=1" in fresh.run("location.search"))
    check("a save changes the show exactly once", probe.ask("state")["revision"] == before + 1)
    return "%d requests, one save, one revision" % (len(asks(page)) + len(asks(other)))


if __name__ == "__main__":
    story(run)
