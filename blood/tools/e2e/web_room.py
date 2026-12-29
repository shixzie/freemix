"""The control room in a real browser: pictures, switching, sound and outputs, each checked at the show itself."""
import json, os, statistics, time, web_room_note
from web_cdp import UNJUDGED, WORK, check, server, story, wait
from web_guides import edited_guides, project_guides

LIVE = "!!document.querySelector('#room[data-link=live]')"


def enter(probe, browser, role, width=1366, height=900, phone=False):
    page = browser.page(browser.context(), width, height, phone)
    probe.enter(page, probe.url + "/room?lang=en", role)
    page.open(probe.url + "/room?lang=en")
    wait("the control room is live", 10, lambda: page.safe(LIVE))
    return page


def pictures(page):
    return page.run("Number(document.getElementById('picture').dataset.count||0)")


# Compare every bus with its tile on the same decoded sheet. Two CDP reads
# can straddle a new frame of the moving cameras.
COLOURS = """(pairs=>{
  const k=document.createElement('canvas'),p=document.getElementById('picture');
  k.width=p.width;k.height=p.height;
  const c=k.getContext('2d',{willReadFrequently:true});c.drawImage(p,0,0);
  const tiles=[...document.querySelectorAll('#tiles .tile')];
  const rgb=(x,y)=>[...c.getImageData(x,y,1,1).data].slice(0,3);
  return pairs.map(([bus,id])=>{
    const t=tiles.findIndex(b=>b.dataset.input===String(id));
    return [bus,id,rgb(bus==='preview'?130:450,60),t<0?null:rgb(t%%4*160+65,180+Math.floor(t/4)*90+30)];
  });
})(%s)"""


def matches(samples):
    return all(b is not None and all(abs(x - y) < 40 for x, y in zip(a, b)) for _, _, a, b in samples)


def alike(page, bus, tile):
    return matches(page.run(COLOURS % json.dumps([[bus, tile]])))


def run(browser, held):
    probe = server()
    held.append(probe.stop)
    page = enter(probe, browser, "operator")

    print("the picture")
    _, first = wait("the first picture", 10, lambda: pictures(page) > 0)
    ink = page.run("(()=>{const p=document.getElementById('picture'),c=document.createElement('canvas');c.width=p.width;c.height=p.height;const x=c.getContext('2d',{willReadFrequently:true});x.drawImage(p,0,0);const d=x.getImageData(0,0,c.width,c.height).data;"
                   "const s=new Set();for(let i=0;i<d.length;i+=404)s.add(d[i]>>5<<6|d[i+1]>>5<<3|d[i+2]>>5);return s.size})()")
    check("the multiview shows real pictures", ink > 4, "%d colours, first after %.2f s" % (ink, first))
    project_guides(page, probe, room=True)
    edited_guides(page, probe)
    was, start = pictures(page), time.monotonic()
    time.sleep(5)
    rate = (pictures(page) - was) / (time.monotonic() - start)
    if rate <= 1 and page.run("document.getElementById('picture-note').textContent").startswith("The show is short of time"):
        UNJUDGED.append("the show was short of time and drew %.1f pictures/s" % rate)
    else:
        check("it moves", 1 < rate <= 5.5, "%.1f pictures/s" % rate)

    print("switching")
    took, drawn = [], []
    for n in range(6):
        now = probe.ask("state")
        to = next(i for i in (1, 2, 3) if i != now["program"])
        web_room_note.idle(page)
        if now["preview"] != to:
            page.press("[data-op=preview][data-input='%d']" % to)
            wait("Preview", web_room_note.PATIENCE, lambda: probe.ask("state")["preview"] == to)
            web_room_note.idle(page)
        wait("Cut is free", 5, lambda: page.run("!document.querySelector('[data-op=cut]').dataset.off"))
        start = time.monotonic()
        page.press("[data-op=cut]")
        wait("the show cuts", web_room_note.PATIENCE, lambda: probe.ask("state")["program"] == to, step=0.002)
        took.append((time.monotonic() - start) * 1000)
        wait("the page shows it", 5, lambda: page.run("document.querySelector('[data-input=\"%d\"]').classList.contains('program')" % to))
        wait("the picture shows Camera %d on Program" % to, 5, lambda: alike(page, "program", to))
        drawn.append((time.monotonic() - start) * 1000)
    receipt = json.loads(wait("the receipt of the last cut", web_room_note.PATIENCE, lambda: page.run("(r=>r&&JSON.parse(r).op==='cut'?r:'')(document.getElementById('room').dataset.receipt)"))[0])
    check("Cut on the page cuts the show", receipt["op"] == "cut" and receipt["frame"] > 0, "median %.0f ms, worst %.0f ms, receipt %s" % (statistics.median(took), max(took), receipt))

    now = probe.ask("state")
    time.sleep(1)
    samples = page.run(COLOURS % json.dumps([[bus, now[bus]] for bus in ("program", "preview")]))
    check("both pictures are what their labels say", matches(samples), samples)
    check("the picture follows a click", max(drawn) < 1500, "median %.0f ms, worst %.0f ms" % (statistics.median(drawn), max(drawn)))

    print("only the keyboard")
    page.run("document.activeElement.blur()")
    to = next(i for i in (1, 2, 3) if i != now["program"])
    if now["preview"] != to:
        page.type(str(to))
        wait("a digit cues", web_room_note.PATIENCE, lambda: probe.ask("state")["preview"] == to)
        web_room_note.idle(page)
    page.type("c")
    wait("C cuts", web_room_note.PATIENCE, lambda: probe.ask("state")["program"] == to)
    web_room_note.idle(page)
    was = probe.ask("state")["revision"]
    page.run("document.getElementById('ms').focus()")
    page.type("1")
    page.run("document.querySelector('[data-op=black]').focus()")
    page.key("Enter")
    wait("it asks again", 3, lambda: "Press again" in page.run("document.getElementById('say').textContent"))
    check("digits and C switch, and not while a number is typed; black asks twice", probe.ask("state")["revision"] == was)
    seen = page.run("(()=>{const f=[...document.querySelectorAll('#room button,#room select,#room input,#room summary')].filter(n=>n.offsetParent&&n.tabIndex<0);return f.length})()")
    check("every control is reached with Tab", seen == 0)

    print("a picture that stops")
    page.run("window.realFetch=window.fetch,window.fetch=(u,...a)=>String(u).includes('/room/picture')?Promise.reject(new Error('test')):window.realFetch(u,...a)")
    wait("an old picture goes", 5, lambda: page.run("getComputedStyle(document.getElementById('picture')).visibility==='hidden'"))
    check("an old picture is hidden while the lights go on", page.run(LIVE))
    page.run("window.fetch=window.realFetch,1")
    wait("the picture returns", 5, lambda: page.run("getComputedStyle(document.getElementById('picture')).visibility==='visible'"))

    print("a show that is short of time")
    # The daemon says how often its pictures come. Here the page is told it by hand, as no script can make a show late on purpose.
    page.run("""window.realFetch=window.fetch,window.fetch=async(u,...a)=>{const r=await window.realFetch(u,...a);
      if(!String(u).includes('/room/picture')||r.status!==200)return r;
      const h=new Headers(r.headers);h.set('X-FreeMix-Every','1600');return new Response(await r.blob(),{status:200,headers:h})},1""")
    note = "document.getElementById('picture-note').textContent"
    wait("the page says it", 5, lambda: page.run(note).startswith("The show is short of time"))
    was, start, looks = pictures(page), time.monotonic(), []
    while time.monotonic() - start < 5:
        looks.append(page.run("document.getElementById('room').dataset.picture"))
        time.sleep(0.1)
    check("a picture that comes every 1.6 s is not taken for one that stopped, and is asked for less often",
          "old" not in looks and 2 <= pictures(page) - was <= 4, "%d pictures in 5 s, %d looks" % (pictures(page) - was, len(looks)))
    page.run("window.fetch=window.realFetch,1")
    wait("the page takes it back", 5, lambda: page.run(note) == "")

    print("the first picture of a page")
    for turn in range(4):
        page.open(probe.url + "/whoami?lang=en")
        time.sleep(1.2)
        now = probe.ask("state")
        to = next(i for i in (1, 2, 3) if i != now["program"])
        probe.ask("cut %d" % to)
        page.run("window.name=''")
        page.open(probe.url + "/room?lang=en")
        wait("the first picture", 10, lambda: page.safe("Number(document.getElementById('picture').dataset.count||0)>0"), step=0.002)
        if not alike(page, "program", to):
            check("the first picture is not an old one", False, "opened after a cut to %d" % to)
    check("the first picture is not an old one", True)

    print("a viewer")
    other = enter(probe, browser, "viewer", 390, 844, True)
    was = probe.ask("state")
    other.press("[data-op=cut]")
    said, _ = wait("the reason", web_room_note.PATIENCE, lambda: web_room_note.said(other))
    check("a viewer is told why", "role" in said and probe.ask("state")["program"] == was["program"], said)
    wide = other.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the page fits a phone", wide[0] <= wide[1], wide)
    other.clean("viewer")

    page.picture(os.path.join(WORK, "room.jpg"))
    other.picture(os.path.join(WORK, "room-phone.jpg"))
    page.clean("operator")
    return "%.1f pictures/s, cut median %.0f ms" % (rate, statistics.median(took))


story(run)
