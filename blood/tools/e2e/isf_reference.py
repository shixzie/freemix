"""The same ISF files drawn by freemix-fx-host and by the JavaScript renderer of ISF's own authors, picture by picture.

isf_reference.py own HOST PROBE RENDERER        multi-pass, buffer and image shaders of our own
isf_reference.py set HOST PROBE RENDERER DIR    every .fs file in DIR with more than one pass, a buffer or a picture

RENDERER is the build of the package interactive-shader-format. It runs in a headless Chromium that reaches no network, in
WebGL, so the parser, the order of the passes, the buffers, the sizes and the compiler are all others than ours.
DIR is not trusted: it is only read, and freemix-fx-host gets copies below FM_WORK. The browser gets text and pictures over
DevTools and opens no file. The wall round it is printed: see wall().
"""
import base64, hashlib, json, os, re, shutil, socket, subprocess, sys, tempfile, threading, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from isf_published import HEIGHT, WIDTH, card_pixel, digest, look, plain, regular, source_pixel, write_card

PICTURES = (1, 2, 6)
# One step of 8 bits for each of the two that round, and one for a filter.
SLACK = 3
# A renderer may put the edge of a shape one pixel further. This share of the places of a published file has to agree.
SHARE = 0.99
# The set at the commit that isf_published.py names, by digest(). Until it is known the row only prints what it got.
SET_DIGEST = None
# Published files that differ, with the reason that somebody found. A reason names who is right and why.
KNOWN_DIFFERENT = {}
# Until somebody has looked at the first run over the set, no run over it gives a verdict.
SET_LOOKED_AT = False


def walked(n):
    """The layer's picture after n steps of 3 to the right and 1 up. Every place says which step brought it."""
    def pixel(x, y):
        steps = min(x // 3, HEIGHT - 1 - y)
        if steps >= n:
            return 0, 0, 0, 255
        r, g, b, a = source_pixel(x - 3 * steps, y + steps)
        return r, g, b, 255 if steps else a
    return pixel


# The file, and what its pictures show by the words of the format. GLSL that WebGL 1 takes as well.
OWN = {
    # Three passes of three sizes. The last one sees both others.
    "chain.fs": ("""/*{"ISFVSN":"2","PASSES":[{"TARGET":"halved","WIDTH":"$WIDTH/2","HEIGHT":"$HEIGHT/2"},
 {"TARGET":"narrow","WIDTH":"$WIDTH/4","HEIGHT":"$HEIGHT"},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = vec4(isf_FragNormCoord, RENDERSIZE.x / 255.0, 1.0);
    else if (PASSINDEX == 1) gl_FragColor = vec4(IMG_NORM_PIXEL(halved, vec2(0.5)).b, RENDERSIZE / 255.0, 1.0);
    else gl_FragColor = vec4(IMG_THIS_NORM_PIXEL(halved).rg * 0.5, IMG_THIS_NORM_PIXEL(narrow).rg);
}
""", lambda n: lambda x, y: ((x + 0.5) * 127.5 / WIDTH, (HEIGHT - y - 0.5) * 127.5 / HEIGHT, 32, 16)),
    # A buffer that grows by the same step in every picture: a lost, a doubled or a cleared one gives another number.
    "count.fs": ("""/*{"ISFVSN":"2","PASSES":[{"TARGET":"sum","PERSISTENT":true},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = vec4(IMG_THIS_PIXEL(sum).rgb + vec3(10.0, 20.0, 30.0) / 255.0, 1.0);
    else gl_FragColor = IMG_THIS_PIXEL(sum);
}
""", lambda n: lambda x, y: (10 * n, 20 * n, 30 * n, 255)),
    # Two buffers. The first reads what the second was in the last picture, the second what the first is in this one.
    "order.fs": ("""/*{"ISFVSN":"2","PASSES":[{"TARGET":"first","PERSISTENT":true},{"TARGET":"second","PERSISTENT":true},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = vec4(IMG_THIS_PIXEL(second).r + 8.0 / 255.0, 0.0, 0.0, 1.0);
    else if (PASSINDEX == 1) gl_FragColor = vec4(IMG_THIS_PIXEL(first).r + 1.0 / 255.0, 0.0, 0.0, 1.0);
    else gl_FragColor = vec4(IMG_THIS_PIXEL(first).r, IMG_THIS_PIXEL(second).r, 0.0, 1.0);
}
""", lambda n: lambda x, y: (9 * n - 1, 9 * n, 0, 255)),
    # The layer's picture walks 3 to the right and 1 up in every picture, through the buffer. Upside down it walks down.
    "walk.fs": ("""/*{"ISFVSN":"2","INPUTS":[{"NAME":"inputImage","TYPE":"image"}],
 "PASSES":[{"TARGET":"kept","PERSISTENT":true},{}]}*/
void main() {
    vec2 at = gl_FragCoord.xy - vec2(3.0, 1.0);
    if (PASSINDEX == 1) gl_FragColor = IMG_THIS_PIXEL(kept);
    else if (at.x < 0.0 || at.y < 0.0) gl_FragColor = IMG_THIS_PIXEL(inputImage);
    else gl_FragColor = vec4(IMG_PIXEL(kept, at).rgb, 1.0);
}
""", walked),
    # Values far outside 0 to 1 have to survive in a buffer of floats.
    "float.fs": ("""/*{"ISFVSN":"2","PASSES":[{"TARGET":"wide","PERSISTENT":true,"FLOAT":true},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = vec4(IMG_THIS_PIXEL(wide).r + 40.0, -4.0, 0.0, 1.0);
    else gl_FragColor = vec4(IMG_THIS_PIXEL(wide).r / 255.0, -IMG_THIS_PIXEL(wide).g / 8.0, 0.0, 1.0);
}
""", lambda n: lambda x, y: (40 * n, 128, 0, 255)),
    # The picture that a file brings, its size, and the same through a pass of half the size.
    "card.fs": ("""/*{"ISFVSN":"2","IMPORTED":{"card":{"PATH":"card.png"}},"PASSES":[{"TARGET":"halved","WIDTH":"$WIDTH/2"},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = IMG_THIS_NORM_PIXEL(card);
    else if (gl_FragCoord.y < 16.0) gl_FragColor = IMG_THIS_NORM_PIXEL(card);
    else gl_FragColor = vec4(IMG_THIS_NORM_PIXEL(halved).rg, IMG_SIZE(card) / 255.0);
}
""", lambda n: lambda x, y: card_pixel(x, y) if y >= 16 else (4 * x, 8 * y, WIDTH, HEIGHT)),
    # Time stands in both on sixteenths of a second.
    "time.fs": ("""/*{"ISFVSN":"2","PASSES":[{"TARGET":"seen","PERSISTENT":true},{}]}*/
void main() {
    if (PASSINDEX == 0) gl_FragColor = vec4(TIME, IMG_THIS_PIXEL(seen).r, 0.0, 1.0);
    else gl_FragColor = IMG_THIS_PIXEL(seen);
}
""", lambda n: lambda x, y: (round(255 * n / 16), round(255 * (n - 1) / 16), 0, 255)),
}

# Its clock is ours: the renderer asks the page what time it is. Every picture is read in the same turn in which it was drawn.
PAGE = r"""
(() => {
    const Real = Date, start = Real.UTC(2026, 0, 1); let clock = 0;
    globalThis.Date = class extends Real {
        constructor(...a) { if (a.length) super(...a); else super(start + clock) }
        static now() { return start + clock }
    };
    performance.now = () => clock;
    const bytes = text => Uint8ClampedArray.from(atob(text), c => c.charCodeAt(0));
    globalThis.drawReference = async job => {
        const canvas = document.createElement('canvas'); canvas.width = job.width; canvas.height = job.height;
        canvas.style.cssText = `width:${job.width}px;height:${job.height}px`; document.body.replaceChildren(canvas);
        const gl = canvas.getContext('webgl', {alpha: true, premultipliedAlpha: false, antialias: false, preserveDrawingBuffer: true});
        if (!gl) return {lacks: 'this Chromium has no WebGL'};
        clock = 0;
        const out = [];
        try {
            const renderer = new interactiveShaderFormat.Renderer(gl);
            renderer.loadSource(job.shader, job.corners || undefined);
            if (renderer.valid === false) return {refused: String(renderer.error)};
            for (const src of job.files) { const i = new Image(); i.src = src; await i.decode(); }
            // The renderer loads the same files by itself. They are in the page already, so this is long enough.
            if (job.files.length) await new Promise(r => setTimeout(r, 300));
            for (const [name, value] of job.values) renderer.setValue(name, value);
            for (const [name, data] of job.images) renderer.setValue(name, new ImageData(bytes(data), job.width, job.height));
            for (let n = 1; n <= Math.max(...job.pictures); n++) {
                clock = n * 62.5;
                gl.clearColor(0, 0, 0, 0); gl.clear(gl.COLOR_BUFFER_BIT);
                renderer.draw(canvas);
                if (!job.pictures.includes(n)) continue;
                const held = gl.getParameter(gl.FRAMEBUFFER_BINDING), raw = new Uint8Array(job.width * job.height * 4);
                gl.bindFramebuffer(gl.FRAMEBUFFER, null);
                gl.readPixels(0, 0, job.width, job.height, gl.RGBA, gl.UNSIGNED_BYTE, raw);
                gl.bindFramebuffer(gl.FRAMEBUFFER, held);
                let text = ''; for (const b of raw) text += String.fromCharCode(b);
                out.push(btoa(text));
            }
            const fault = gl.getError();
            return fault ? {refused: 'WebGL error ' + fault} : {pictures: out};
        } catch (e) { return {refused: String(e)} }
        finally { gl.getExtension('WEBGL_lose_context')?.loseContext() }
    };
    return typeof interactiveShaderFormat === 'object' && typeof interactiveShaderFormat.Renderer === 'function';
})()
"""


# No name is found, everything else goes to a proxy that is not there, also what is meant for this computer, and WebRTC too.
CLOSED = ["--host-resolver-rules=MAP * ~NOTFOUND", "--proxy-server=http://127.0.0.1:9", "--proxy-bypass-list=<-loopback>",
          "--force-webrtc-ip-handling-policy=disable_non_proxied_udp"]
# What a page can try, against a door of this script. No answer counts: the door says whether anybody came.
KNOCK = """(async address => {
    const soon = new Promise(r => setTimeout(r, 1500)), tries = [fetch('http://' + address + '/a', {mode: 'no-cors'}).catch(() => 0)];
    const picture = new Image(); picture.src = 'http://' + address + '/b';
    try { new WebSocket('ws://' + address + '/c') } catch (e) {}
    await Promise.all([soon, ...tries]);
})"""


def filters(pid):
    """How many system call filters a process has. A snap gives its programs one from the start."""
    with open(f"/proc/{pid}/status") as file:
        return int(re.search(r"^Seccomp_filters:\s*(\d+)", file.read(), re.M).group(1))


def wall(first, processes, sandbox, room):
    """What stands round the shaders, in words. `processes` are the browser's: pid and command line."""
    out = ["a network of its own" if room else "THE WEAKER WALL: only flags keep it from the network, no network namespace"]
    drawing = [pid for pid, words in processes if "--type=gpu-process" in words]
    if not sandbox:
        out.append("without Chromium's own sandbox")
    elif drawing and all(filters(pid) > filters(first) for pid in drawing):
        out.append("inside Chromium's own sandbox, also the process that draws")
    else:
        out.append("inside Chromium's own sandbox, BUT NOT the process that draws")
    return "; ".join(out)


class Skip(Exception):
    """This file cannot be compared, and why."""


def header(text):
    """The header of a file, for the renderer's values. FreeMix reads the file with its own parser."""
    found = re.search(r"/\*(.*?)\*/", text, re.S)
    try:
        said = json.loads(found.group(1)) if found else None
    except ValueError as why:
        raise Skip(f"its header is no plain JSON: {why}")
    if not isinstance(said, dict):
        raise Skip("it has no header")
    return said


def bare(leaf):
    return leaf.removeprefix("./")


def subject(said):
    """Whether it has more than one pass, a buffer or a picture of its own."""
    passes = said.get("PASSES") or []
    return len(passes) > 1 or any("TARGET" in p for p in passes) or bool(said.get("IMPORTED"))


def raw(pixel):
    return bytes(round(v) for y in range(HEIGHT) for x in range(WIDTH) for v in pixel(x, y))


def job(text, corners, folder, pictures=PICTURES):
    """What the page has to draw, FreeMix's word for the inputs, and the pictures that the file brings."""
    said = header(text)
    if re.search(r"\bDATE\b", text):
        raise Skip("it draws the date")
    names, values, images, missing = [], [], [], None
    for one in said.get("INPUTS") or []:
        name, kind = one["NAME"], one["TYPE"]
        if kind == "image":
            names.append(name)
        elif kind in ("audio", "audioFFT"):
            raise Skip("it draws sound")
        elif kind == "event":
            values.append((name, False))
        elif "DEFAULT" not in one:
            missing = name
        else:
            values.append((name, bool(one["DEFAULT"]) if kind == "bool" else one["DEFAULT"]))
    if set(names) == {"startImage", "endImage"}:
        raise Skip("it is a transition, and freemix-fx-probe draws only their beginning")
    if missing:
        raise Skip(f"{missing} has no DEFAULT")
    if names == ["inputImage"]:
        role, images = "effect", [("inputImage", raw(source_pixel))]
    elif names:
        raise Skip("it has more pictures than a layer")
    else:
        role = "source"
    brought = said.get("IMPORTED") or {}
    leaves = [one["PATH"] for one in (brought.values() if isinstance(brought, dict) else brought)]
    files = []
    for leaf in leaves:
        path = os.path.join(folder, bare(leaf))
        if "/" in bare(leaf) or not os.path.lexists(path) or not regular(path):
            raise Skip(f"its picture {leaf} is not a file beside it")
        kind = "png" if leaf.lower().endswith(".png") else "jpeg"
        with open(path, "rb") as file:
            files.append(f"data:image/{kind};base64," + base64.b64encode(file.read()).decode())
        # The page is no folder, so the renderer gets the picture itself in place of its name.
        text = text.replace(json.dumps(leaf), json.dumps(files[-1]), 1)
    return dict(width=WIDTH, height=HEIGHT, shader=text, corners=corners, values=values, files=files, pictures=list(pictures),
                images=[(n, base64.b64encode(p).decode()) for n, p in images]), role, [bare(leaf) for leaf in leaves]


def upright(text):
    """WebGL gives the bottom row first."""
    data, row = base64.b64decode(text), WIDTH * 4
    if len(data) != row * HEIGHT:
        raise ValueError(f"{len(data)} bytes for a picture")
    return b"".join(data[y * row:(y + 1) * row] for y in reversed(range(HEIGHT)))


def compare(ours, theirs):
    """How many places differ by more than SLACK, and the worst one in words."""
    count, worst, words = 0, SLACK, ""
    for at in range(0, len(ours), 4):
        a, b = ours[at:at + 4], theirs[at:at + 4]
        far = max(abs(p - q) for p, q in zip(a, b))
        count += far > SLACK
        if far > worst:
            place = at // 4
            worst, words = far, f"{place % WIDTH},{place // WIDTH} is {tuple(a)} here and {tuple(b)} there"
    return count, words


def both(page, host, probe, folder, leaf, pictures):
    """The pictures of the two renderers. Skip if one of them does not draw the file."""
    with open(os.path.join(folder, leaf), encoding="utf8", errors="replace") as file:
        text = file.read(1 << 20)
    corners, beside = None, os.path.join(folder, leaf[:-3] + ".vs")
    if os.path.lexists(beside):
        with open(beside, encoding="utf8", errors="replace") as file:
            corners = file.read(1 << 20)
    order, role, leaves = job(text, corners, folder, pictures)
    ours = []
    for n in pictures:
        pixels, why = look(probe, host, folder, leaf, role, n, leaves)
        if pixels is None:
            raise Skip(f"FreeMix does not draw it: {why}")
        ours.append(pixels)
    got = page.draw(order)
    if got.get("lacks"):
        print("NEEDS WebGL:", got["lacks"])
        sys.exit(77)
    if got.get("refused"):
        raise Skip(f"the other renderer does not draw it: {got['refused']}")
    return ours, [upright(one) for one in got["pictures"]]


def judge_own(leaf, wanted, ours, theirs):
    """What is wrong, in words. `wanted` tells who of the two is right."""
    out = []
    for n, a, b in zip(PICTURES, ours, theirs):
        truth = raw(wanted(n))
        count, words = compare(a, b)
        right = [name for name, one in (("FreeMix", a), ("the other one", b)) if not compare(one, truth)[0]]
        if count:
            out.append(f"{leaf}, picture {n}: {count} of {WIDTH * HEIGHT} places differ, right is {right[0] if right else 'neither'}. {words}")
        elif not right:
            out.append(f"{leaf}, picture {n}: both agree and neither is as expected. " + compare(a, truth)[1].replace(" there", " expected"))
    return out


def judge_set(leaf, ours, theirs):
    """Whether a published file agrees, and what to print."""
    count, words = compare(ours, theirs)
    same = 1 - count / (WIDTH * HEIGHT)
    return same >= SHARE, f"{same:.1%} of the places agree" + (f". {words}" if words else "")


def own(page, host, probe, work):
    for leaf, (text, _) in OWN.items():
        with open(os.path.join(work, leaf), "x", encoding="utf8") as out:
            out.write(text)
    write_card(os.path.join(work, "card.png"))
    faults = []
    for leaf, (_, wanted) in OWN.items():
        try:
            found = judge_own(leaf, wanted, *both(page, host, probe, work, leaf, PICTURES))
        except Skip as why:
            found = [f"{leaf}: {why}"]
        faults += found
        if not found:
            print(f"the same in both\t{leaf}")
    return faults


def published(page, host, probe, work, source):
    names = sorted(n for n in os.listdir(source) if n.endswith(".fs") and regular(os.path.join(source, n)))
    faults, same, other, skipped = [], 0, 0, 0
    for number, leaf in enumerate(names):
        with open(os.path.join(source, leaf), encoding="utf8", errors="replace") as file:
            text = file.read(1 << 20)
        try:
            said = header(text)
        except Skip as why:
            # Said for every such file: whether it is one of those that this script is about cannot be told.
            skipped += 1
            print("not compared", plain(leaf), plain(str(why)), sep="\t")
            continue
        if not subject(said):
            continue
        folder = os.path.join(work, str(number))
        os.mkdir(folder)
        brought = said.get("IMPORTED") or {}
        pictures = [str(one.get("PATH")) for one in (brought.values() if isinstance(brought, dict) else brought)]
        for name in [leaf, leaf[:-3] + ".vs", *map(bare, pictures)]:
            path = os.path.join(source, name)
            if "/" not in name and os.path.lexists(path) and regular(path):
                shutil.copyfile(path, os.path.join(folder, name))
        try:
            ours, theirs = both(page, host, probe, folder, leaf, PICTURES[-1:])
        except (Skip, KeyError, TypeError, AttributeError) as why:
            skipped += 1
            print("not compared", plain(leaf), plain(str(why) if isinstance(why, Skip) else f"a header of another form: {why!r}"), sep="\t")
            continue
        good, words = judge_set(leaf, ours[0], theirs[0])
        same, other = same + good, other + (not good)
        reason = KNOWN_DIFFERENT.get(leaf)
        print("the same in both" if good else "different", plain(leaf), plain(words + (f" [{reason}]" if reason else "")), sep="\t")
        if not good and not reason:
            faults.append(f"{leaf}: {words}")
    print(f"{same} the same in both, {other} different, {skipped} not compared")
    if not same:
        faults.append("no published file was the same in both")
    return faults


def main():
    if len(sys.argv) not in (5, 6) or sys.argv[1] != ("own" if len(sys.argv) == 5 else "set"):
        sys.exit(__doc__)
    from chromium_start import BASE
    from web_cdp import WORK, Browser, Failed

    class Reference(Browser):
        """The other renderer, in pages that reach nothing."""
        def __init__(self, build):
            self.build, self.at, self.sandbox = build, None, True
            # There is no graphics card. Newer Chromiums draw WebGL in software only when they are told to.
            words = CLOSED + ["--enable-unsafe-swiftshader"]
            try:
                self.begin("isf", words, None, [w for w in BASE if w != "--no-sandbox"])
            except (Failed, OSError) as why:
                self.close()
                with open(os.path.join(WORK, "isf.log"), errors="replace") as file:
                    print("Chromium does not start with its own sandbox:", plain(str(why)), "|", plain(file.read()[-300:]))
                self.sandbox = False
                self.begin("isf", words, None)

        def close(self):
            super().close()
            shutil.rmtree(os.path.join(WORK, "isf.home"), ignore_errors=True)

        def processes(self):
            """Those of its own group."""
            listed = subprocess.run(["ps", "-ww", "-eo", "pid=,pgid=,args="], capture_output=True, text=True, check=True).stdout
            rows = [line.split(None, 2) for line in listed.splitlines()]
            return [(int(r[0]), r[2]) for r in rows if len(r) == 3 and int(r[1]) == self.child.pid]

        def knock(self):
            """How often a page of this browser reaches a door on this computer. It must not."""
            came = []
            with socket.create_server(("127.0.0.1", 0)) as door:
                def watch():
                    while True:
                        try:
                            came.append(door.accept()[0].close())
                        except OSError:
                            return
                threading.Thread(target=watch, daemon=True).start()
                socket.create_connection(door.getsockname(), 5).close()
                page = self.page(self.context(), 640, 480, False)
                page.run(KNOCK + "('127.0.0.1:%d')" % door.getsockname()[1])
            return len(came) - 1

        def draw(self, order):
            if self.at is None:
                self.at = self.page(self.context(), 640, 480, False)
                self.at.run(self.build + "\n;0")
                if not self.at.run(PAGE):
                    raise Failed("the build of interactive-shader-format does not have the renderer")
            start = time.monotonic()
            try:
                return self.at.run(f"drawReference({json.dumps(order)})")
            except Failed as why:
                if time.monotonic() - start < 25:
                    raise
                # It still draws. The next file gets a page of its own.
                self.at = None
                raise Skip(f"the other renderer takes too long: {why}")

    host, probe = sys.argv[2:4]
    with open(sys.argv[4], "rb") as file:
        build = file.read()
    with open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "isf_renderer.lock"), encoding="utf8") as file:
        lock = dict(line.split() for line in file if line.strip() and not line.startswith("#"))
    if hashlib.sha256(build).hexdigest() != lock["build-sha256"]:
        print("NEEDS the build of interactive-shader-format that isf_renderer.lock names, this one has other bytes")
        sys.exit(77)
    if len(sys.argv) == 6:
        got = digest(sys.argv[5])
        print("the set: sha256", got)
        if SET_DIGEST and got != SET_DIGEST:
            print("NEEDS the published set at the commit that isf_published.py names, this one has other bytes")
            sys.exit(77)
    browser = Reference(build.decode())
    try:
        print("Chromium:", browser.version, "| interactive-shader-format:", lock["version"])
        came = browser.knock()
        room = os.environ.get("FM_ISF_ROOM") == "own"
        stood = wall(browser.child.pid, browser.processes(), browser.sandbox, room)
        print("wall:", stood)
        if came:
            sys.exit(f"FAIL the browser reached this computer {came} times; no shader was given to it")
        with tempfile.TemporaryDirectory(prefix="isf-", dir=os.path.realpath(WORK)) as folder:
            faults = own(browser, host, probe, folder) if len(sys.argv) == 5 else published(browser, host, probe, folder, sys.argv[5])
        # The process that draws may have started late, or a second time.
        if wall(browser.child.pid, browser.processes(), browser.sandbox, room) != stood:
            print("wall at the end:", wall(browser.child.pid, browser.processes(), browser.sandbox, room))
    except Failed as why:
        faults = [str(why)]
    finally:
        browser.close()
    unseen = len(sys.argv) == 6 and not SET_LOOKED_AT
    for fault in faults:
        print("DIFFERENT" if unseen else "FAIL", plain(fault))
    if unseen:
        print("NO VERDICT: nobody has looked yet at what differs in the published set, KNOWN_DIFFERENT in isf_reference.py")
        sys.exit(75)
    sys.exit(1 if faults else 0)


if __name__ == "__main__":
    main()
