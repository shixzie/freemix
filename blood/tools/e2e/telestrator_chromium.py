"""Two tablets that draw at the same time on /draw, an operator, a flood and a revocation, in a real Chromium."""
import json, os, statistics, subprocess, threading, time
import web_cdp
from web_cdp import BIN, WORK, Failed, Probe, check, story, wait

STROKES = 60        # from each of the two devices
LASER = 700         # ms
GRID = 65535

# Runs before the page's own scripts. It only watches: when the pen went down,
# which order carried that place, and when the studio's stream brought it back.
WATCH = r"""
(()=>{
  const now=()=>performance.timeOrigin+performance.now();
  const fm=window.__tele={down:0,sent:[],back:[],csp:[],refused:{},bytes:0};
  // Reads a canvas of the page through one of its own, so that the page's stays as it is.
  const own=document.createElement('canvas'),og=own.getContext('2d',{willReadFrequently:true});
  fm.read=(id,x,y,w,h)=>{const c=document.getElementById(id);w=Math.max(1,Math.round(w*c.width));h=Math.max(1,Math.round(h*c.height));
    own.width=w;own.height=h;og.drawImage(c,-Math.round(x*(c.width-1)),-Math.round(y*(c.height-1)));return og.getImageData(0,0,w,h).data;};
  document.addEventListener('securitypolicyviolation',e=>fm.csp.push(e.violatedDirective+' '+e.blockedURI));
  document.addEventListener('pointerdown',e=>{fm.down=now();fm.wall=Date.now();fm.kind=e.pointerType;fm.force=e.pressure;},true);
  const ask=window.fetch;
  window.fetch=async(url,init)=>{
    if(init&&init.body){const b=JSON.parse(init.body);if(b.op==='ink'&&b.at===0&&b.points.length)fm.sent.push({x:b.points[0],y:b.points[1],t:fm.down,d:fm.wall});}
    const r=await ask(url,init);
    if(!r.ok)fm.refused[r.status]=(fm.refused[r.status]||0)+1;
    return r;
  };
  const decode=TextDecoder.prototype.decode;
  const rest=new WeakMap();
  TextDecoder.prototype.decode=function(...a){
    const text=decode.apply(this,a),at=now(),parts=((rest.get(this)||'')+text).split('\n\n');
    rest.set(this,parts.pop());
    for(const p of parts){
      if(!p.startsWith('event: ink'))continue;
      fm.bytes+=p.length;
      for(const m of JSON.parse(p.slice(p.indexOf('data:')+5)).marks)if(!m.at&&m.points.length)fm.back.push({x:m.points[0],y:m.points[1],t:at,d:Date.now()});
    }
    return text;
  };
})();
"""


class TeleProbe(Probe):
    def start(self):
        self.log = open(os.path.join(WORK, self.name + ".err"), "ab")
        self.child = subprocess.Popen(
            [os.path.join(BIN, "freemix-tele-probe"), "--port", str(self.port), "--state-dir", self.state],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=self.log)
        line = self.child.stdout.readline()
        if not line:
            raise Failed("the probe did not start: %s" % open(self.log.name).read()[-800:])
        self.hello = json.loads(line)
        self.url = self.hello["url"]

    def layer(self):
        path = os.path.join(WORK, "layer.rgba")
        got = self.ask("layer " + path)
        with open(path, "rb") as f:
            data = f.read()
        return Layer(got["width"], got["height"], data)

    def board(self):
        return self.ask("board")["marks"]


class Layer:
    def __init__(self, width, height, data):
        self.w, self.h, self.data = width, height, data

    def at(self, fx, fy):
        if not self.data:
            return (0, 0, 0, 0)
        i = (round(fy * (self.h - 1)) * self.w + round(fx * (self.w - 1))) * 4
        return tuple(self.data[i:i + 4])

    def inked(self):
        return sum(1 for a in self.data[3::4] if a)

    def clear_outside(self, boxes):
        """Whether every inked pixel lies in one of the boxes, given in parts of the picture."""
        spans = [(int(x0 * self.w), int(y0 * self.h), int(x1 * self.w), int(y1 * self.h)) for x0, y0, x1, y1 in boxes]
        for y in range(self.h):
            row = self.data[(y * self.w) * 4 + 3:(y * self.w + self.w) * 4:4]
            for x0, y0, x1, y1 in spans:
                if y0 <= y < y1:
                    row = row[:max(x0, 0)] + bytes(max(x1, 0) - max(x0, 0)) + row[max(x1, 0):]
            if any(row):
                return False
        return True


class Tablet:
    """One paired device with its own cookies."""

    def __init__(self, browser, probe, name, role, width=1180, height=820):
        self.name = name
        self.page = browser.page(browser.context(), width, height, False)
        self.page.call("Page.addScriptToEvaluateOnNewDocument", {"source": WATCH})
        code = probe.ask("pair " + role)["code"]
        self.page.open(probe.url + "/operator?lang=en#pair=" + code)
        wait(name + " is paired", 15, lambda: self.page.safe("!location.href.includes('pair=')&&document.readyState==='complete'"))
        time.sleep(0.3)
        self.page.open(probe.url + "/draw?lang=en")

    def ready(self):
        wait(self.name + " may draw", 10, lambda: (self.page.safe("document.getElementById('status').textContent") or "").startswith("Ready"))
        self.page.run("document.getElementById('stage').scrollIntoView({block:'center'})")
        self.box = self.page.run("(()=>{const r=document.getElementById('board').getBoundingClientRect();return [r.left,r.top,r.width,r.height]})()")

    def key(self, css):
        self.page.press(css)
        self.page.run("document.getElementById('stage').scrollIntoView({block:'center'})")
        self.box = self.page.run("(()=>{const r=document.getElementById('board').getBoundingClientRect();return [r.left,r.top,r.width,r.height]})()")

    def pen(self, kind, fx, fy, force):
        x, y = self.box[0] + fx * self.box[2], self.box[1] + fy * self.box[3]
        self.page.call("Input.dispatchMouseEvent", {
            "type": kind, "x": x, "y": y, "button": "left", "buttons": 0 if kind == "mouseReleased" else 1,
            "clickCount": 1, "force": force, "pointerType": "pen"})

    def stroke(self, points, gap=0.008, lift=True):
        """A pen line whose pressure rises from light to full."""
        for n, (fx, fy) in enumerate(points):
            self.pen("mousePressed" if n == 0 else "mouseMoved", fx, fy, min(1, 0.2 + 0.8 * n / max(len(points) - 1, 1)))
            time.sleep(gap)
        if lift:
            self.pen("mouseReleased", *points[-1], 0)

    def status(self):
        return self.page.safe("document.getElementById('status').textContent") or ""

    def tele(self, what):
        return self.page.run("__tele." + what)

    def shown_at(self, fx, fy):
        """The pixel that this device shows."""
        return tuple(self.page.run("[...__tele.read('board',%r,%r,0,0)]" % (fx, fy)))


def line(x0, y0, x1, y1, n=12):
    return [(x0 + (x1 - x0) * i / (n - 1), y0 + (y1 - y0) * i / (n - 1)) for i in range(n)]


def together(*jobs):
    """Runs all at the same time."""
    faults = []

    def one(job):
        try:
            job()
        except Exception as why:
            faults.append(why)
    threads = [threading.Thread(target=one, args=(job,)) for job in jobs]
    for t in threads:
        t.start()
    for t in threads:
        t.join()
    if faults:
        raise faults[0]


def solid(pixel, color):
    return pixel[3] > 230 and all(abs(a - b) < 30 for a, b in zip(pixel, color))


RED, BLUE, YELLOW = (255, 32, 32), (0, 200, 255), (255, 220, 0)


def echoes(sent, back, clock="t"):
    """Milliseconds from a pen going down to the studio's copy of that stroke. Two
    pages have only the wall clock in common ("d"), which counts whole ones."""
    out = []
    for s in sent:
        hits = [b[clock] - s[clock] for b in back if abs(b["x"] - s["x"]) <= 2 and abs(b["y"] - s["y"]) <= 2 and b[clock] >= s[clock] - 1]
        if not hits:
            raise Failed("a stroke never came back: %s" % s)
        out.append(min(hits))
    return out


def summary(name, ms):
    ms = sorted(ms)
    return "%s: median %.1f ms, 95%% %.1f ms, worst %.1f ms of %d strokes" % (name, statistics.median(ms), ms[int(len(ms) * 0.95) - 1], ms[-1], len(ms))


def run(browser, held):
    probe = TeleProbe()
    held.append(probe.stop)
    probe.ask("cut 2")
    probe.ask("cut 1")
    probe.ask("laser %d" % LASER)
    probe.ask("button 1 2")
    ana = Tablet(browser, probe, "Ana", "graphics")
    bo = Tablet(browser, probe, "Bo", "graphics", 820, 1180)
    olga = Tablet(browser, probe, "Olga", "operator")
    together(ana.ready, bo.ready)
    check("two tablets and an operator are signed in", probe.ask("devices")["count"] == 3)

    print("two devices at once")
    bo.key("[data-ink='00c8ff']")
    together(lambda: ana.stroke(line(0.1, 0.2, 0.4, 0.2), 0.03), lambda: bo.stroke(line(0.6, 0.7, 0.9, 0.7), 0.03))
    wait("both strokes are on the board", 3, lambda: len([m for m in probe.board() if not m["open"]]) == 2)
    board = probe.board()
    check("both are pen strokes of different people", sorted(m["writer"] for m in board) == [0, 1] and all(m["tool"] == "pen" for m in board))
    for m in board:
        check("writer %d's pressure rises along the stroke" % m["writer"], m["pressure"] and m["pressure"][0] < 90 and m["pressure"][-1] > 200, "%d to %d" % (m["pressure"][0], m["pressure"][-1]))
    check("the browser said it was a pen", ana.tele("kind") == "pen", "force %.2f at first" % ana.tele("force"))
    for who in (ana, bo):
        wait("%s sees both strokes" % who.name, 3, lambda: solid(who.shown_at(0.39, 0.2), RED) and solid(who.shown_at(0.89, 0.7), BLUE))
    check("each device shows both strokes", True)
    layer = probe.layer()
    check("the layer has red ink where Ana drew and blue where Bo drew", solid(layer.at(0.39, 0.2), RED) and solid(layer.at(0.89, 0.7), BLUE), "%s %s" % (layer.at(0.39, 0.2), layer.at(0.89, 0.7)))
    check("and nothing anywhere else", layer.clear_outside([(0.08, 0.17, 0.42, 0.23), (0.58, 0.67, 0.92, 0.73)]), "%d of %d pixels have ink" % (layer.inked(), layer.w * layer.h))
    light = sum(1 for n in range(-20, 21) if layer.at(0.12, 0.2 + n / 720)[3])
    heavy = sum(1 for n in range(-20, 21) if layer.at(0.39, 0.2 + n / 720)[3])
    check("a pen pressed harder draws a wider line", heavy > light, "%d and %d rows" % (light, heavy))

    print("the same order for everyone")
    together(lambda: ana.stroke(line(0.45, 0.45, 0.55, 0.45), 0.02), lambda: bo.stroke(line(0.5, 0.35, 0.5, 0.55), 0.02))
    wait("the crossing is on the board", 3, lambda: len([m for m in probe.board() if not m["open"]]) == 4)
    truth = probe.layer().at(0.5, 0.45)
    for who in (ana, bo):
        wait("%s shows the crossing as the layer has it" % who.name, 3, lambda: solid(who.shown_at(0.5, 0.45), truth[:3]))
    check("where strokes cross, both devices and the layer have the same one on top", True, str(truth))

    print("undo, tools and stamps")
    ana.key("#undo")
    wait("Ana's last stroke is gone", 3, lambda: len(probe.board()) == 3)
    left = probe.board()
    check("undo takes only the presser's own last stroke", sorted(m["writer"] for m in left) == [0, 1, 1] and probe.layer().at(0.46, 0.45)[3] == 0 and solid(probe.layer().at(0.5, 0.5), BLUE))
    ana.key("#redo")
    wait("and comes back", 3, lambda: len(probe.board()) == 4)
    check("redo brings it back", True)
    for tool, points in (("rectangle", [(0.1, 0.35), (0.2, 0.5)]), ("ellipse", [(0.22, 0.35), (0.32, 0.5)]), ("arrow", [(0.1, 0.6), (0.3, 0.6)]), ("highlighter", line(0.1, 0.8, 0.3, 0.8))):
        ana.key("[data-tool='%s']" % tool)
        ana.stroke(points)
        wait("a %s is on the board" % tool, 3, lambda: any(m["tool"] == tool and not m["open"] for m in probe.board()))
    ana.key("[data-tool='text']")
    ana.page.run("document.getElementById('words').value='Goal 1'")
    ana.stroke([(0.75, 0.3)])
    wait("words are on the board", 3, lambda: any(m["tool"] == "text" and m["text"] == "Goal 1" for m in probe.board()))
    ana.key("[data-tool='image']")
    ana.stroke([(0.45, 0.8)])
    wait("a stamp is on the board", 3, lambda: any(m["tool"] == "image" for m in probe.board()))
    layer = probe.layer()
    glass = layer.at(0.2, 0.8)
    words = [m for m in probe.board() if m["tool"] == "text"][0]["points"]
    inside = sum(1 for y in range(int(words[1] / GRID * 719), int(words[3] / GRID * 719)) for x in range(int(words[0] / GRID * 1279), int(words[2] / GRID * 1279)) if layer.data[(y * 1280 + x) * 4 + 3] > 128)
    check("box, circle, arrow, highlighter, words and image are in the layer",
          layer.at(0.1, 0.42)[3] > 200 and layer.at(0.27, 0.35)[3] > 200 and layer.at(0.2, 0.6)[3] > 200 and 60 < glass[3] < 160 and inside > 300,
          "highlighter alpha %d, %d pixels of words" % (glass[3], inside))
    check("a shape is hollow", layer.at(0.15, 0.42)[3] == 0 and layer.at(0.27, 0.42)[3] == 0)
    x, y = (words[0] + words[2]) / 2 / GRID, (words[1] + words[3]) / 2 / GRID
    wait("Bo gets the words' picture", 3, lambda: bo.page.run(
        "(()=>{const d=__tele.read('board',%r,%r,%r,%r);let n=0;for(let i=3;i<d.length;i+=4)if(d[i]>128)n++;return n>60})()"
        % (words[0] / GRID, words[1] / GRID, (words[2] - words[0]) / GRID, (words[3] - words[1]) / GRID)))
    check("the other device shows the words", True, "around %.2f, %.2f" % (x, y))

    print("pointer")
    before = probe.board()
    ana.key("[data-tool='pointer']")
    spot = (0.7, 0.5)
    ana.stroke(line(0.65, 0.5, *spot), 0.03)
    wait("the pointer is in the layer", 1, lambda: probe.layer().at(*spot)[3] > 60, 0.005)
    start = time.monotonic()
    wait("Bo sees the pointer", 1, lambda: bo.shown_at(*spot)[3] > 30)
    check("the pointer is in no stored mark", probe.board() == before)
    wait("the pointer fades", 3, lambda: probe.layer().at(*spot)[3] == 0)
    took = time.monotonic() - start
    check("the pointer is gone after its time", took < LASER / 1000 + 0.6, "%.2f s with %d ms set in the project" % (took, LASER))
    wait("and on the other device", 2, lambda: bo.shown_at(*spot)[3] == 0)
    check("nothing of it is left", probe.board() == before)

    print("pen to studio and back, %d strokes while both draw" % (2 * STROKES))
    olga.page.run("document.getElementById('clear_all').click()")
    wait("the operator clears everything", 3, lambda: probe.board() == [])
    check("an operator clears the board, which nobody else may", ana.page.run("document.getElementById('clear_all').hidden") and probe.layer().inked() == 0)
    ana.key("[data-tool='pen']")
    for who in (ana, bo):
        who.page.run("__tele.sent=[];__tele.back=[];0")

    def many(who, x, shift):
        for n in range(STROKES):
            row, column = n % 20, n // 20
            fx, fy = x + column * 0.12, 0.05 + row * 0.045 + shift
            who.stroke(line(fx, fy, fx + 0.08, fy, 5), 0.012)
            time.sleep(0.12 + 0.03 * (n % 3))
    together(lambda: many(ana, 0.05, 0), lambda: many(bo, 0.55, 0.01))
    wait("every stroke is on the board", 5, lambda: len([m for m in probe.board() if not m["open"]]) == 2 * STROKES)
    time.sleep(0.3)
    sent = {who.name: who.tele("sent") for who in (ana, bo)}
    back = {who.name: who.tele("back") for who in (ana, bo)}
    own = echoes(sent["Ana"], back["Ana"]) + echoes(sent["Bo"], back["Bo"])
    cross = echoes(sent["Ana"], back["Bo"], "d") + echoes(sent["Bo"], back["Ana"], "d")
    check("all strokes were timed", len(own) == 2 * STROKES and len(cross) == 2 * STROKES)
    numbers = summary("pen down to own studio echo", own) + "; " + summary("to the other device", cross)
    check("the studio's echo is quick", statistics.median(own) < 100 and max(own) < 500 and max(cross) < 500, numbers)
    check("no order was refused at a drawing pace", not ana.tele("refused") and not bo.tele("refused"), "%s %s" % (ana.tele("refused"), bo.tele("refused")))

    print("picture underneath")
    ana.key("[data-see='program']")
    look = "document.getElementById('under').hidden?null:[...__tele.read('under',0.5,0.98,0,0)]"
    probe.ask("cut 3")
    wait("Ana sees Program under the marks", 5, lambda: (ana.page.run(look) or [0, 0, 0, 0])[1] > 150)
    check("Program is under the marks", True, str(ana.page.run(look)))
    probe.ask("cut 1")

    print("buttons of the show")
    wait("the button is on the operator's page", 3, lambda: olga.page.safe("!!document.querySelector('[data-slot=\"1\"]')"))
    check("it carries the shortcut's name", olga.page.run("document.querySelector('[data-slot=\"1\"]').textContent") == "1 \u00b7 Cut to 2")
    ana.key("[data-slot='1']")
    wait("Ana is told no", 3, lambda: "cannot do this" in ana.status())
    check("a role that cannot cut cannot cut with a button either", probe.ask("state")["program"] == 1, ana.status())
    olga.page.press("[data-slot='1']")
    wait("Program follows the button", 3, lambda: probe.ask("state")["program"] == 2)
    check("an operator's press changes Program", True)

    for who in (ana, bo, olga):
        bad = [m for m in who.page.logs if m[0] != "network"] + who.tele("csp")
        check("%s: no script errors, console errors or policy violations" % who.name, not bad, str(bad[:4]) if bad else "")
    refusals = [m for who in (ana, bo, olga) for m in who.page.logs if m[0] == "network"]
    check("the only refused request was Ana's button", len(refusals) == 1 and "403" in refusals[0][1], str(refusals)[:200])

    print("a flood")
    marks = len(probe.board())
    # The same device's page, sending far faster than any hand.
    ana.page.run("""(()=>{window.__flood={sent:0,ok:0,codes:{}};const key=document.getElementById('desk').dataset.key,seat=Number(sessionStorage.getItem('freemix-draw'));
      const end=performance.now()+4000;const one=async()=>{while(performance.now()<end){__flood.sent++;
      const r=await fetch('/draw/ink',{method:'POST',headers:{'X-FreeMix-Draw':key,'Content-Type':'application/json'},body:JSON.stringify({op:'rub',seat,points:[1,1]})});
      const why=(await r.json()).refusal||'ok';__flood.codes[why]=(__flood.codes[why]||0)+1;}};for(let i=0;i<6;i++)one();})()""")
    bo.page.run("__tele.sent=[];__tele.back=[];0")
    for n in range(20):
        bo.stroke(line(0.1 + 0.03 * n, 0.96, 0.12 + 0.03 * n, 0.98, 4), 0.012)
        time.sleep(0.1)
    wait("Bo's strokes arrive during the flood", 5, lambda: len([m for m in probe.board() if not m["open"]]) == marks + 20)
    time.sleep(0.5)
    calm = echoes(bo.tele("sent"), bo.tele("back"))
    wait("the flood ends", 5, lambda: ana.page.run("performance.now()>0&&Object.values(__flood.codes).reduce((a,b)=>a+b,0)===__flood.sent"))
    codes = ana.page.run("__flood.codes")
    check("a flooding device is slowed down and then cut off", codes.get("busy", 0) > 100 and codes.get("barred", 0) + codes.get("seat_over", 0) > 0 and codes.get("ok", 0) < 260, str(codes))
    check("the other device draws on meanwhile", len(calm) == 20 and max(calm) < 500, summary("its echo", calm))
    wait("Ana is told", 5, lambda: "half a minute" in ana.status())
    check("the page says why", True, ana.status())

    print("a revoked device")
    bo.stroke(line(0.4, 0.9, 0.45, 0.9), 0.02, lift=False)
    start = time.monotonic()
    probe.ask("revoke 1")
    wait("Bo is told", 4, lambda: "pair the device again" in bo.status())
    took = time.monotonic() - start
    count = len(probe.board())
    bo.stroke(line(0.4, 0.85, 0.5, 0.85), 0.02)
    time.sleep(0.5)
    check("a revoked device is cut off at once and draws nothing more", len(probe.board()) == count and not any(m["open"] for m in probe.board()), "%.2f s" % took)
    code = bo.page.run("fetch('/draw/state',{headers:{'X-FreeMix-Draw':document.getElementById('desk').dataset.key}}).then(r=>r.status)")
    check("its requests are refused", code == 401, str(code))
    check("the operator's page goes on", olga.page.run("fetch('/draw/state',{headers:{'X-FreeMix-Draw':document.getElementById('desk').dataset.key}}).then(r=>r.status)") == 200)
    return numbers


story(run)
