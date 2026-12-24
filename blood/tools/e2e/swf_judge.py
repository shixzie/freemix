"""Makes movies, turns each into a title and compares it with Ruffle. Usage: swf_judge.py PROBE WORK FONT.ttf RUFFLE

Ruffle runs in a headless Chromium. It samples a pixel four times, so it draws
everything four times as large and the result is averaged down. Both leave the
stage clear, and colors are compared multiplied by opacity.
"""
import functools
import http.server
import os
import re
import struct
import subprocess
import sys
import threading
import time
import base64
import zlib

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from svg_judge import LOUD, measure, moved_right, places, premultiplied  # noqa: E402
import web_cdp  # noqa: E402

MEAN, EDGE, FINER = 0.3, 0.003, 4
# A picture placed by itself is a fill that repeats, so a smoothing player mixes its opposite rims. Ours keeps clean rims.
RIMS = {"PICTURES": 0.015}
STAGE = (32, 64, 96)

SWFC = {
    "SHAPES": """
.box plate width=120 height=50 color=#ffffff fill=#c1121f line=4
.circle dot r=25 color=#003049 fill=#f77f00 line=2
.outline leaf:
    M 0,0
    C 40,-30 80,-30 100,0
    C 80,30 40,30 0,0
.end
.filled leaf1 outline=leaf fill=#2a9d8f color=#264653 line=3
.put plate x=12 y=10
.put dot x=150 y=8
.put leaf1 x=30 y=105 rotate=-10
.put small=leaf1 x=150 y=90 scalex=40% scaley=60%
""",
    "GRADIENTS": """
.gradient sky:
    0% #ff0000
    40% #ffff00
    100% #0000ff
.end
.gradient sun radial:
    0% #ffffff
    50% #ff8800
    100% #330000
.end
.outline square:
    M 0,0
    L 90,0
    L 90,90
    L 0,90
    L 0,0
.end
.filled one outline=square fill=sky line=0
.filled two outline=square fill=sun line=0
.put one x=10 y=30
.put two x=110 y=30 rotate=15
""",
    "TINTS": """
.box plate width=60 height=60 fill=#e63946 line=0
.sprite pair
    .put p1=plate x=0 y=0
    .put p2=plate x=30 y=30 alpha=50%
.end
.put a=pair x=10 y=10
.put b=pair x=110 y=40 alpha=50% red=-1 blue=+80
""",
    "LETTERS": """
.font sans filename="@FONT@"
.text hello font=sans text="Résumé, AV & co." size=70% color=#ffffff
.text small font=sans text="lower third 0123" size=40% color=#ffd166
.put hello x=10 y=50
.put small x=20 y=110 rotate=-4
""",
    "PICTURES": """
.png tiles "@WORK@/tiles.png"
.put tiles x=20 y=20
.put big=tiles x=110 y=20 scalex=200% scaley=150%
""",
}


def chunk(kind, body):
    return struct.pack(">I", len(body)) + kind + body + struct.pack(">I", zlib.crc32(kind + body))


def png(w, h, pixel):
    rows = b"".join(b"\0" + b"".join(bytes(pixel(x, y)) for x in range(w)) for y in range(h))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b"")


def shared():
    """swfmill: a row of areas that share their edges, so that every inner edge has two fills, on both sides."""
    colors = [(230, 57, 70), (241, 250, 238), (168, 218, 220), (69, 123, 157)]
    fills = "".join(f'<Solid><color><Color red="{r}" green="{g}" blue="{b}" alpha="{a}"/></color></Solid>' for (r, g, b), a in zip(colors, (255, 255, 160, 255)))
    edges = []
    # The outside, clockwise, a piece for each area, then the three walls between them; the last wall runs upward.
    for i in range(4):
        edges.append(f'<ShapeSetup x="{400 + i * 700}" y="600" fillStyle0="0" fillStyle1="{i + 1}" lineStyle="{1 if i % 2 else 0}"/><LineTo x="700" y="0"/>')
    edges.append('<ShapeSetup fillStyle0="0" fillStyle1="4"/><CurveTo x1="500" y1="800" x2="-500" y2="800"/>')
    for i in range(3, -1, -1):
        edges.append(f'<ShapeSetup fillStyle0="0" fillStyle1="{i + 1}"/><LineTo x="-700" y="0"/>')
    edges.append('<ShapeSetup fillStyle0="0" fillStyle1="1"/><LineTo x="0" y="-1600"/>')
    for i in (1, 2):
        edges.append(f'<ShapeSetup x="{400 + i * 700}" y="600" fillStyle0="{i + 1}" fillStyle1="{i}"/><CurveTo x1="{300 * (-1) ** i}" y1="800" x2="{-300 * (-1) ** i}" y2="800"/>')
    edges.append('<ShapeSetup x="2500" y="2200" fillStyle0="3" fillStyle1="4"/><LineTo x="0" y="-1600"/><ShapeSetup/>')
    line = '<LineStyle width="60"><color><Color red="20" green="20" blue="20" alpha="255"/></color></LineStyle>'
    return movie(f"""<DefineShape3 objectID="1"><bounds><Rectangle left="370" right="3730" top="570" bottom="2230"/></bounds>
<styles><StyleList><fillStyles>{fills}</fillStyles><lineStyles>{line}</lineStyles></StyleList></styles>
<shapes><Shape><edges>{''.join(edges)}</edges></Shape></shapes></DefineShape3>
{put(1, 1, 0, 0)}""")


def movie(tags):
    r, g, b = STAGE
    return f"""<?xml version="1.0"?>
<swf version="8" compressed="1"><Header framerate="25" frames="1"><size><Rectangle left="0" right="4000" top="0" bottom="3000"/></size><tags>
<FileAttributes hasMetaData="0" allowABC="0" suppressCrossDomainCaching="0" swfRelativeURLs="0" useNetwork="0"/>
<SetBackgroundColor><color><Color red="{r}" green="{g}" blue="{b}"/></color></SetBackgroundColor>
{tags}
<ShowFrame/><End/></tags></Header></swf>
"""


def put(depth, thing, x, y, more=""):
    return f'<PlaceObject2 replace="0" depth="{depth}" objectID="{thing}"{more}><transform><Transform transX="{x}" transY="{y}"/></transform></PlaceObject2>'


def clips():
    """swfmill: a round mask over two bars, then a bar above the depths that it covers. swfc writes masks in an order that players misread."""
    def shape(n, color, steps):
        r, g, b = color
        x, y = steps[0]
        lines = "".join(f'<LineTo x="{s[0]}" y="{s[1]}"/>' if len(s) == 2 else f'<CurveTo x1="{s[0]}" y1="{s[1]}" x2="{s[2]}" y2="{s[3]}"/>' for s in steps[1:])
        return (f'<DefineShape3 objectID="{n}"><bounds><Rectangle left="0" right="4000" top="0" bottom="3000"/></bounds><styles><StyleList><fillStyles><Solid><color>'
                f'<Color red="{r}" green="{g}" blue="{b}" alpha="255"/></color></Solid></fillStyles><lineStyles/></StyleList></styles><shapes><Shape><edges>'
                f'<ShapeSetup x="{x}" y="{y}" fillStyle1="1"/>{lines}<ShapeSetup/></edges></Shape></shapes></DefineShape3>')

    def bar(n, color, w, h):
        return shape(n, color, [(0, 0), (w, 0), (0, h), (-w, 0), (0, -h)])
    drop = [(800, 0), (800, 0, 0, 800), (0, 800, -800, 0), (-800, 0, 0, -800), (0, -800, 800, 0)]
    return movie(shape(1, (255, 255, 255), drop) + bar(2, (6, 214, 160), 4000, 600) + bar(3, (239, 71, 111), 600, 3000)
                 + put(1, 1, 1200, 400, ' clipDepth="4"') + put(2, 2, 0, 700) + put(3, 3, 1800, 0) + put(5, 2, 0, 2400))


class Ruffle:
    def __init__(self, folder):
        class Files(http.server.SimpleHTTPRequestHandler):
            extensions_map = {**http.server.SimpleHTTPRequestHandler.extensions_map, ".wasm": "application/wasm"}

            def log_message(self, *_):
                pass
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), functools.partial(Files, directory=folder))
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.browser = web_cdp.Browser("ruffle")
        self.context = self.browser.context()

    def draw(self, name, w, h):
        page = self.browser.page(self.context, w, h, False)
        page.call("Emulation.setDefaultBackgroundColorOverride", {"color": {"r": 0, "g": 0, "b": 0, "a": 0}})
        page.open(f"http://127.0.0.1:{self.server.server_port}/show.html?{name}")
        web_cdp.wait(f"Ruffle shows {name}", 60, lambda: page.safe("window.shown===true"))
        time.sleep(0.5)
        return base64.b64decode(page.call("Page.captureScreenshot", {"format": "png"})["data"])


SHOW = """<!doctype html><style>html,body{margin:0;overflow:hidden;background:transparent}ruffle-player{display:block;width:100vw;height:100vh}</style>
<script>window.RufflePlayer={config:{publicPath:"/ruffle/",wmode:"transparent",scale:"exactFit",letterbox:"off",quality:"best",autoplay:"on",
unmuteOverlay:"hidden",splashScreen:false,contextMenu:"off",allowNetworking:"none",allowScriptAccess:false,logLevel:"error"}}</script>
<script src="/ruffle/ruffle.js"></script><script>addEventListener("load",async()=>{
const p=window.RufflePlayer.newest().createPlayer();document.body.appendChild(p);
p.addEventListener("loadedmetadata",()=>requestAnimationFrame(()=>requestAnimationFrame(()=>{window.shown=true})));
await p.ruffle().load({url:location.search.slice(1)+".swf"});});</script>"""


def main():
    probe, work, font, folder = sys.argv[1:]
    open(f"{work}/tiles.png", "wb").write(png(40, 40, lambda x, y: (40 + x * 5, 200 - y * 4, 90 if (x // 10 + y // 10) % 2 else 220)))
    movies = []
    for name, body in SWFC.items():
        source = f"{work}/{name}.sc"
        text = body.replace("@FONT@", font).replace("@WORK@", work)
        open(source, "w", encoding="utf-8").write(f'.flash filename="{work}/{name}.swf" bbox=200x150 version=8 fps=25 compress background=#{"%02x%02x%02x" % STAGE}\n{text}\n.end\n')
        made = subprocess.run(["swfc", source], capture_output=True, text=True)
        if made.returncode or not os.path.exists(f"{work}/{name}.swf"):
            sys.exit(f"swfc {name}: {made.stdout} {made.stderr}")
        movies.append(name)
    for name, text in (("SHARED", shared()), ("CLIPS", clips())):
        open(f"{work}/{name}.xml", "w").write(text)
        subprocess.run(["swfmill", "xml2swf", f"{work}/{name}.xml", f"{work}/{name}.swf"], check=True)
        movies.append(name)
    os.symlink(folder, f"{work}/ruffle")
    open(f"{work}/show.html", "w").write(SHOW)
    ruffle = Ruffle(work)
    print(f"Ruffle in {ruffle.browser.version}")
    bad = 0
    for name in movies:
        path = f"{work}/{name}.swf"
        for scale in (1, 3):
            w, h = 200 * scale, 150 * scale
            said = subprocess.run([probe, path, f"{work}/{name}.rgba", str(w), str(h)], capture_output=True, text=True)
            if said.returncode:
                bad += 1
                print(f"FAIL {name} {w}x{h}: {said.stderr.strip()}")
                continue
            losses = [line for line in said.stdout.splitlines() if not line.startswith("elements=") and "stage color" not in line]
            open(f"{work}/{name}.png", "wb").write(ruffle.draw(name, w * FINER, h * FINER))
            ours = premultiplied(open(f"{work}/{name}.rgba", "rb").read())
            theirs = subprocess.run(["ffmpeg", "-v", "error", "-i", f"{work}/{name}.png", "-vf", f"format=gbrap,premultiply=inplace=1,scale={w}:{h}:flags=area,format=rgba",
                                     "-f", "rawvideo", "-pix_fmt", "rgba", "-"], check=True, capture_output=True).stdout
            if len(ours) != len(theirs):
                sys.exit(f"{name}: {len(ours)} bytes instead of {len(theirs)}")
            m = measure(ours, theirs)
            moved = measure(moved_right(ours, w), theirs)
            edge = RIMS.get(name, EDGE)
            ok = m[0] <= MEAN and m[1] <= edge and not losses and not (moved[0] <= MEAN and moved[1] <= edge)
            bad += not ok
            head = open(path, "rb").read(4)
            print(f"{'ok  ' if ok else 'FAIL'} {name} ({head[:3].decode()} {head[3]}) {w}x{h}: mean {m[0]:.3f}/255, {m[1]:.3%} of pixels over {LOUD}, worst {m[2]}"
                  f" (one pixel off: mean {moved[0]:.3f}, {moved[1]:.3%}) {said.stdout.splitlines()[0]}{' '.join([''] + losses)}")
            if not ok:
                print(f"     {places(ours, theirs, w, h)}")
    ruffle.browser.close()
    sys.exit(1 if bad else 0)


main()
