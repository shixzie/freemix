"""The same ISF files drawn by freemix-fx-host and by the JavaScript renderer of ISF's own authors, picture by picture.

isf_reference.py own HOST PROBE RENDERER        multi-pass, buffer and image shaders of our own
isf_reference.py set HOST PROBE RENDERER DIR    every .fs file in DIR with more than one pass, a buffer or a picture

RENDERER is the build of the package interactive-shader-format. It runs in a headless Chromium that reaches no network, in
WebGL, so the parser, the order of the passes, the buffers, the sizes and the compiler are all others than ours.
DIR is not trusted: it is only read, and freemix-fx-host gets copies below FM_WORK. The browser gets text and pictures over
DevTools and opens no file. Without Chromium's own sandbox round it nothing is drawn: NEEDS and 77.
"""
import base64, hashlib, json, os, re, shutil, signal, socket, subprocess, sys, tempfile, threading, time
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
from isf_published import HEIGHT, WIDTH, card_pixel, digest, look, plain, regular, source_pixel, write_card

LOCK = os.path.join(os.path.dirname(os.path.abspath(__file__)), "isf_renderer.lock")
PICTURES = (1, 2, 6)
# One step of 8 bits for each of the two that round, and one for a filter.
SLACK = 3
# A renderer may put the edge of a shape one pixel further. This share of the places of a published file has to agree.
SHARE = 0.99
# The set at the commit that isf_published.py names, by digest(). Until it is known the row only prints what it got.
SET_DIGEST = None
# Published files that differ: the share of places that agree all the same, and the reason that somebody found, which names
# who is right and why. A file that agrees less than this is a fault again.
KNOWN_DIFFERENT = {}
# Published files that FreeMix refuses and the other one draws, with the reason.
KNOWN_REFUSED = {}
# How many published files must be the same, those of one single colour left out. Until somebody has looked at the first run
# and written it here, and SET_DIGEST too, no run over a set gives a verdict.
SET_SAME = None


def walked(n):
    """The layer's picture after n steps of 3 to the right and 1 up. Every place says which step brought it."""
    def pixel(x, y):
        steps = min(x // 3, HEIGHT - 1 - y)
        if steps >= n:
            return 0, 0, 0, 255
        r, g, b, a = source_pixel(x - 3 * steps, y + steps)
        return r, g, b, 255 if steps else a
    return pixel


def controls(n):
    """Four stripes: the numbers and flags, the colour, the place, and the last ones with the event, which is never sent."""
    return lambda x, y: ((64, 102, 153, 255), (51, 102, 204, 128), (40, 60, 0, 255), (191, 51, 77, 255))[x // 16]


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
    # One control of every kind, with the values that the header starts with. A wrong or a lost one gives another colour.
    "controls.fs": ("""/*{"ISFVSN":"2","INPUTS":[{"NAME":"level","TYPE":"float","MIN":0.0,"MAX":1.0,"DEFAULT":0.25},
 {"NAME":"far","TYPE":"float","MIN":-10.0,"MAX":10.0,"DEFAULT":-7.5},{"NAME":"yes","TYPE":"bool","DEFAULT":1},
 {"NAME":"no","TYPE":"bool","DEFAULT":0},{"NAME":"choice","TYPE":"long","VALUES":[2,6,9],"LABELS":["a","b","c"],"DEFAULT":6},
 {"NAME":"tint","TYPE":"color","DEFAULT":[0.2,0.4,0.8,0.5]},{"NAME":"spot","TYPE":"point2D","DEFAULT":[40.0,60.0]},
 {"NAME":"fire","TYPE":"event"}]}*/
void main() {
    if (gl_FragCoord.x < 16.0) gl_FragColor = vec4(level, yes ? 0.4 : 1.0, float(choice) / 10.0, 1.0);
    else if (gl_FragCoord.x < 32.0) gl_FragColor = tint;
    else if (gl_FragCoord.x < 48.0) gl_FragColor = vec4(spot / 255.0, 0.0, 1.0);
    else gl_FragColor = vec4(-far / 10.0, no ? 1.0 : 0.2, fire ? 1.0 : 0.3, 1.0);
}
""", controls),
    # The first picture has number 0, and nothing before it.
    "clock.fs": ("""/*{"ISFVSN":"2"}*/
void main() { gl_FragColor = vec4(float(FRAMEINDEX) / 10.0, TIMEDELTA * 8.0, 0.0, 1.0); }
""", lambda n: lambda x, y: (round(25.5 * (n - 1)), 0 if n == 1 else 128, 0, 255)),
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
    """How many system call filters a process has. A snap gives its programs one from the start. A process that has just
    ended raises OSError."""
    with open(f"/proc/{pid}/status") as file:
        return int(re.search(r"^Seccomp_filters:\s*(\d+)", file.read(), re.M).group(1))


def wall(processes):
    """What Chromium's own sandbox lacks round the code of others, or nothing. `processes`: pid and command line. A process
    in it has more filters than the browser itself. One without a sandbox is no wall, whatever the options were."""
    # What was started may stay beside the browser with the same words, outside the snap and without a filter.
    own = [filters(pid) for pid, words in processes if "--type=" not in words and "--user-data-dir=" in words]
    if not own:
        return "the browser itself was not found"
    for kind, what in (("renderer", "runs the page"), ("gpu-process", "draws")):
        pids = [pid for pid, words in processes if f"--type={kind}" in words]
        if not pids:
            return f"no process that {what} was found"
        if not all(filters(pid) > max(own) for pid in pids):
            return f"the process that {what} is not in it"
    return ""


def wall_now(listed):
    """wall() for the processes that `listed` gives. When one ends while it is looked at, all are listed again."""
    for _ in range(5):
        try:
            return wall(listed())
        except OSError:
            time.sleep(0.1)
    return "its processes end as fast as they are looked at"


class Skip(Exception):
    """This file cannot be compared, and why."""


class Refused(Skip):
    """FreeMix does not draw a file that the other renderer draws."""


class Fault(Exception):
    """The comparison itself did not take place as it should."""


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
        raise Fault(f"{len(data)} bytes for a picture")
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
    """The pictures of the two renderers, as many as were asked for. Skip if one of them does not draw the file."""
    with open(os.path.join(folder, leaf), encoding="utf8", errors="replace") as file:
        text = file.read(1 << 20)
    corners, beside = None, os.path.join(folder, leaf[:-3] + ".vs")
    if os.path.lexists(beside):
        with open(beside, encoding="utf8", errors="replace") as file:
            corners = file.read(1 << 20)
    order, role, leaves = job(text, corners, folder, pictures)
    ours, refusal = [], ""
    for n in pictures:
        try:
            pixels, why = look(probe, host, folder, leaf, role, n, leaves)
        except subprocess.TimeoutExpired:
            pixels, why = None, "it takes too long"
        if pixels is None:
            refusal = f"FreeMix does not draw it: {why}"
            break
        ours.append(pixels)
    got = page.draw(order)
    if got.get("lacks"):
        raise Fault(got["lacks"])
    if got.get("refused"):
        raise Skip(f"the other renderer does not draw it: {got['refused']}" + (f"; {refusal}" if refusal else ""))
    if refusal:
        raise Refused(refusal)
    theirs = [upright(one) for one in got.get("pictures") or []]
    if len(theirs) != len(pictures) or len(ours) != len(pictures):
        raise Fault(f"{len(ours)} pictures here and {len(theirs)} there, and {len(pictures)} were asked for")
    return ours, theirs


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


def flat(pixels):
    """One single colour. That two renderers agree on it says little."""
    return pixels == pixels[:4] * (len(pixels) // 4)


def judge_set(leaf, ours, theirs):
    """What a published file is: same, flat or different; whether that is a fault; and what to print."""
    count, words = compare(ours, theirs)
    share = 1 - count / (WIDTH * HEIGHT)
    known, reason = KNOWN_DIFFERENT.get(leaf, (None, ""))
    said = f"{share:.1%} of the places agree" + (f". {words}" if words else "")
    if share >= SHARE:
        return "flat" if flat(ours) else "same", False, said + (" and KNOWN_DIFFERENT still names it" if reason else "")
    if known is None:
        return "different", True, said
    return "different", share < known, said + f" [at least {known:.1%}: {reason}]"


def own(page, host, probe, work, faults):
    """Everything that is wrong goes into `faults` as soon as it is known, so nothing that comes later can hide it."""
    for leaf, (text, _) in OWN.items():
        with open(os.path.join(work, leaf), "x", encoding="utf8") as out:
            out.write(text)
    write_card(os.path.join(work, "card.png"))
    for leaf, (_, wanted) in OWN.items():
        try:
            found = judge_own(leaf, wanted, *both(page, host, probe, work, leaf, PICTURES))
        except (Skip, Fault) as why:
            found = [f"{leaf}: {why}"]
        faults += found
        if not found:
            print(f"the same in both\t{leaf}")


def published(page, host, probe, work, source, faults, open_questions):
    """`open_questions` are the faults that somebody can answer with a reason or a number in this file."""
    names = sorted(n for n in os.listdir(source) if n.endswith(".fs") and regular(os.path.join(source, n)))
    counts = dict(same=0, flat=0, different=0, refused=0, skipped=0)
    for number, leaf in enumerate(names):
        with open(os.path.join(source, leaf), encoding="utf8", errors="replace") as file:
            text = file.read(1 << 20)
        try:
            said = header(text)
            # A file without a header that can be read is named: whether it is one of these cannot be told.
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
            ours, theirs = both(page, host, probe, folder, leaf, PICTURES[-1:])
        except Fault as why:
            faults.append(f"{leaf}: {why}")
            continue
        except Refused as why:
            counts["refused"] += 1
            reason = KNOWN_REFUSED.get(leaf, "")
            print("refused here only", plain(leaf), plain(str(why) + (f" [{reason}]" if reason else "")), sep="\t")
            if not reason:
                open_questions.append(f"{leaf}: {why}")
            continue
        except (Skip, KeyError, TypeError, AttributeError) as why:
            counts["skipped"] += 1
            said = str(why) if isinstance(why, Skip) else f"a header of another form: {why!r}"
            print("not compared", plain(leaf), plain(said), sep="\t")
            continue
        kind, wrong, words = judge_set(leaf, ours[0], theirs[0])
        counts[kind] += 1
        shown = {"same": "the same in both", "flat": "one colour in both"}.get(kind, kind)
        print(shown, plain(leaf), plain(words), sep="\t")
        if wrong:
            open_questions.append(f"{leaf}: {words}")
    print("{same} the same in both, {flat} of one single colour in both, {different} different, {refused} refused here only, "
          "{skipped} not compared".format(**counts))
    if not counts["same"]:
        faults.append("no published file was the same in both")
    elif SET_SAME and counts["same"] < SET_SAME:
        faults.append(f"{counts['same']} published files are the same in both, and it must be {SET_SAME}")


def verdict(whole_set, faults, open_questions):
    """The exit code, after everything that is wrong was printed. Only an open question can wait for somebody to look."""
    unseen = whole_set and (SET_SAME is None or SET_DIGEST is None)
    for fault in faults:
        print("FAIL", plain(fault))
    for one in open_questions:
        print("TO LOOK AT" if unseen else "FAIL", plain(one))
    if faults or open_questions and not unseen:
        return 1
    if unseen:
        print("NO VERDICT: nobody has looked yet at what differs in the published set: SET_SAME and SET_DIGEST in isf_reference.py")
        return 75
    return 0


def main():
    if len(sys.argv) not in (5, 6) or sys.argv[1] != ("own" if len(sys.argv) == 5 else "set"):
        sys.exit(__doc__)
    from chromium_start import BASE
    from web_cdp import WORK, Browser, Failed

    class Reference(Browser):
        """The other renderer, in pages that reach nothing, in a Chromium with its own sandbox or in none."""
        def __init__(self, build):
            self.build, self.at, self.child = build, None, None
            # There is no graphics card. Newer Chromiums draw WebGL in software only when they are told to.
            words = CLOSED + ["--enable-unsafe-swiftshader"]
            try:
                self.begin("isf", words, None, [w for w in BASE if w != "--no-sandbox"])
            except BaseException:
                self.close()
                raise

        def close(self):
            # The whole group: a shader that still draws must not outlive this script.
            if self.child:
                super().close()
            shutil.rmtree(os.path.join(WORK, "isf.home"), ignore_errors=True)

        def processes(self):
            """Those of its own group."""
            listed = subprocess.run(["ps", "-ww", "-eo", "pid=,pgid=,args="], capture_output=True, text=True, check=True).stdout
            rows = [line.split(None, 2) for line in listed.splitlines()]
            return [(int(r[0]), r[2]) for r in rows if len(r) == 3 and int(r[1]) == self.child.pid]

        def lacks(self):
            """What the wall or the drawing lacks before any code of others is here, or nothing."""
            page = self.page(self.context(), 640, 480, False)
            if not page.run("!!document.createElement('canvas').getContext('webgl')"):
                return "WebGL in this Chromium"
            hole = wall_now(self.processes)
            return hole and "a Chromium whose own sandbox holds: " + hole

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

    def ended(number, frame):
        sys.exit(128 + number)

    # `timeout` ends this script by a signal, and Chromium is in a group of its own.
    for number in (signal.SIGTERM, signal.SIGINT, signal.SIGHUP):
        signal.signal(number, ended)
    host, probe = sys.argv[2:4]
    with open(sys.argv[4], "rb") as file:
        build = file.read()
    with open(LOCK, encoding="utf8") as file:
        lock = dict(line.split() for line in file if line.strip() and not line.startswith("#"))
    if hashlib.sha256(build).hexdigest() != lock["build-sha256"]:
        needs("the build of interactive-shader-format that isf_renderer.lock names, this one has other bytes")
    whole_set = len(sys.argv) == 6
    if whole_set:
        got = digest(sys.argv[5])
        print("the set: sha256", got)
        if SET_DIGEST and got != SET_DIGEST:
            needs("the published set at the commit that isf_published.py names, this one has other bytes")
    if os.geteuid() == 0:
        needs("an ordinary user: Chromium has no sandbox for root")
    try:
        browser = Reference(build.decode())
    except Failed as why:
        with open(os.path.join(WORK, "isf.log"), errors="replace") as file:
            needs(f"a Chromium that starts with its own sandbox: {why}, {file.read()[-300:]}")
    faults, open_questions = [], []
    try:
        print("Chromium:", browser.version, "| interactive-shader-format:", lock["version"])
        lacks = browser.lacks()
        if lacks:
            needs(lacks)
        print("wall: Chromium's own sandbox, round the page and round the process that draws")
        came = browser.knock()
        if came:
            raise Fault(f"the browser reached this computer {came} times; no shader was given to it")
        with tempfile.TemporaryDirectory(prefix="isf-", dir=os.path.realpath(WORK)) as folder:
            if whole_set:
                published(browser, host, probe, folder, sys.argv[5], faults, open_questions)
            else:
                own(browser, host, probe, folder, faults)
        # A process may have started a second time since.
        hole = wall_now(browser.processes)
        if hole:
            raise Fault("the wall fell while they drew: " + hole)
    except (Failed, Fault) as why:
        # Also a Chromium that died: never a question that is open.
        faults.append(str(why))
    finally:
        browser.close()
    sys.exit(verdict(whole_set, faults, open_questions))


def needs(what):
    print("NEEDS", plain(what))
    sys.exit(77)


if __name__ == "__main__":
    main()
