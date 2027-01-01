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


def music(page, viewer, show):
    """Prepare bindings as the editor, then operate them only with real browser presses."""
    def clocks():
        return json.loads(show.cli("remote", "127.0.0.1:%d" % show.control, "clock", "list", "--json"))

    def midi_counters():
        # The statistics worker publishes its page separately from live alerts.
        rows = show.agent("stats.get", {})["rows"]
        return {r["metric"]: r.get("value") for r in rows if r["metric"] in ("tempo.input_lost", "tempo.missed_pulses")}

    def press(selector, op, twice=False):
        web_room_note.idle(page)
        web_room_note.arm(page)
        page.press(selector)
        if twice:
            check("a single press does not stop all layers", page.run("!!document.querySelector('#music .armed')"))
            page.press(selector)
        receipt, _ = wait("the room acknowledges " + op, web_room_note.PATIENCE,
                          lambda: page.run("document.getElementById('room').dataset.receipt||''"))
        check("the intended control acted", json.loads(receipt)["op"] == op, receipt)

    show.agent("clocks.setTempo", {"milli_bpm": 120000}, "edit")
    for edit in ("output 4", "bind 1 1 2 trigger=hold", "bind 2 1 3 trigger=toggle"):
        show.agent("clocks.editGrid", {"edit": edit}, "edit")
    for p in (page, viewer):
        p.press("#music > summary")
        wait("the open panel shows the clock", 5, lambda: "120 BPM" in p.run("document.getElementById('beat-now').textContent"))
    check("viewer sees the live grid without authority to play it",
          viewer.run("document.getElementById('pad-1-1').matches(':disabled')&&document.getElementById('beat-now').textContent!==''"))
    wide = viewer.run("[document.documentElement.scrollWidth,innerWidth]")
    check("the expanded grid scrolls inside a phone page", wide[0] <= wide[1], wide)
    wait("both assigned pads are prepared", 6, lambda: page.run("!document.getElementById('pad-col-1').matches(':disabled')"))
    press("#pad-col-1", "grid-column")
    voices = clocks()["clip_grid"]["voices"]
    check("both layers take the same press", [v["layer"] for v in voices] == [1, 2] and voices[0]["press"] == voices[1]["press"], voices)
    press("#pad-live-1 [data-op=grid-release]", "grid-release")
    remaining = clocks()["clip_grid"]["voices"]
    check("release leaves the Toggle voice playing", len(remaining) == 1 and remaining[0]["layer"] == 2 and
          remaining[0]["press"] == voices[1]["press"], remaining)
    press("[data-op=beat-halve]", "beat-halve")
    check("the browser halved the live clock", clocks()["tempo"]["now"]["milli_bpm"] == 60000)
    press("[data-op=beat-start]", "beat-start")
    page.run("(()=>{const f=document.getElementById('grid-when');f.value='phrase';f.dispatchEvent(new Event('change',{bubbles:true}));return 1})()")
    press("#pad-1-1", "grid-pad")
    check("the pad waits for the next phrase and interlocks the grid",
          clocks()["launches"]["armed"]["quantum"] == "Phrase" and page.run("document.getElementById('pad-col-1').matches(':disabled')"))
    press("[data-op=beat-cancel]", "beat-cancel")
    check("the scheduled launch is cancelled", clocks()["launches"]["last"]["state"] == "Cancelled")
    press("[data-op=grid-all]", "grid-all", twice=True)
    check("both layers are stopped", clocks()["clip_grid"]["voices"] == [])
    show.agent("clocks.setTempo", {"milli_bpm": 120000, "midi": "in"}, "edit")
    wait("a missing external beat clock raises an alert", 5, lambda: "MIDI lost" in page.run("document.getElementById('beat-alert').textContent"))
    check("the page locks local tempo controls during MIDI loss", page.run("document.querySelector('[data-op=beat-start]').matches(':disabled')"))
    strip = """(async()=>{const r=await fetch('/operator?lang=en',{cache:'no-store'});
      const doc=new DOMParser().parseFromString(await r.text(),'text/html');
      if(!r.ok||!doc.querySelector('a[href*="/room"]'))return null;
      return (doc.getElementById('alerts')?.textContent||'').includes('MIDI clock lost')})()"""
    wait("the daemon alerts on the main operator page", 6, lambda: page.run(strip) is True, step=.25)
    counts, _ = wait("the station reports both MIDI counters", 6, midi_counters, step=.5)
    check("only the input is missing on the isolated station", counts == {"tempo.input_lost": 1, "tempo.missed_pulses": 0}, counts)
    show.agent("clocks.clearTempo", {}, "edit")
    wait("disabling the external clock clears its alert", 5, lambda: page.run("!document.getElementById('beat-alert').textContent"))
    wait("the main operator page resolves the same alert", 6, lambda: page.run(strip) is False, step=.25)
    wait("opting out retires the MIDI counters", 6, lambda: not midi_counters(), step=.5)
    for p in (page, viewer):
        p.press("#music > summary")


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
    print("tempo and clips")
    music(page, other, probe)
    other.clean("viewer")

    page.picture(os.path.join(WORK, "room.jpg"))
    other.picture(os.path.join(WORK, "room-phone.jpg"))
    page.clean("operator")
    return "%.1f pictures/s, cut median %.0f ms" % (rate, statistics.median(took))


story(run)
