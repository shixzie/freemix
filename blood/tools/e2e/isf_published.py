"""Shaders through freemix-fx-host: which ones load, why the others do not, and what they draw.

isf_published.py own HOST PROBE WORK        files of our own, one per form that published files use
isf_published.py set HOST PROBE WORK DIR    every .fs file directly in DIR. PROBE may be - : then nothing is drawn.

DIR is not trusted. Its files are copied into a new directory below WORK and read by the confined helper only.
"""
import hashlib, json, os, re, shutil, stat, struct, subprocess, sys, tempfile, zlib

WIDTH, HEIGHT = 64, 32
# A scan takes 60 seconds at most, with a new process for each file.
FILES_PER_SCAN = 40
SOFTWARE = {"PATH": "/usr/bin:/bin", "LC_ALL": "C", "LIBGL_ALWAYS_SOFTWARE": "1", "LP_NUM_THREADS": "1"}


def scan(host, folder, images):
    """One row per shader of `folder`. `images` has the approved (shader, picture) names."""
    command = [host, "--scan", folder]
    for shader, picture in images:
        command += ["--image", shader, picture]
    done = subprocess.run(command, env=SOFTWARE, stdin=subprocess.DEVNULL, capture_output=True, timeout=90)
    rows = [json.loads(line) for line in done.stdout.decode("utf8", "replace").splitlines()]
    want = sorted(n for n in os.listdir(folder) if n.endswith(".fs"))
    if done.returncode not in (0, 3) or sorted(r["file"] for r in rows) != want:
        sys.exit(f"FAIL the scan of {folder} ended with {done.returncode} after {len(rows)} of {len(want)} files: "
                 + done.stderr.decode("utf8", "replace")[-400:])
    return rows


def look(probe, host, folder, leaf, role, frames=6, images=()):
    """Picture number `frames` of the shader, as rows of RGBA, the top row first."""
    if probe == "-":
        return None, "not drawn without freemix-fx-probe"
    inputs = {"source": "0", "effect": "1", "mixer": "2"}[role]
    done = subprocess.run([probe, host, "--look", folder, leaf, inputs, str(frames), *images], env=SOFTWARE,
                          stdin=subprocess.DEVNULL, capture_output=True, timeout=60)
    if done.returncode or len(done.stdout) != WIDTH * HEIGHT * 4:
        return None, done.stderr.decode("utf8", "replace").strip()[-600:] or f"exit {done.returncode}"
    return done.stdout, ""


def source_pixel(x, y):
    """What the probe sends as the layer's picture. Every place has its own colour."""
    return (x, y, 200 - y, 255 - x)


def differs(pixels, wanted, slack=1):
    """The first place that is not as `wanted(x, y)` says, in words."""
    for y in range(HEIGHT):
        for x in range(WIDTH):
            at = (y * WIDTH + x) * 4
            got, want = tuple(pixels[at:at + 4]), wanted(x, y)
            if any(abs(g - w) > slack for g, w in zip(got, want)):
                return f"pixel {x},{y} is {got}, expected {tuple(want)}"
    return ""


def byte(value):
    return round(min(1.0, max(0.0, value)) * 255)


def mixed(a, b, amount):
    return tuple(byte(p + (q - p) * amount) for p, q in zip(a, b))


# One file of our own per form. Published files have every one of them, and none of their text is here.
OWN = {
    # The four spellings of a flag, and the limits that some files give it.
    "flags.fs": """/*{"ISFVSN":"2","INPUTS":[
 {"NAME":"a","TYPE":"bool","DEFAULT":0},{"NAME":"b","TYPE":"bool","DEFAULT":1,"MIN":0,"MAX":1},
 {"NAME":"c","TYPE":"bool","DEFAULT":0.0},{"NAME":"d","TYPE":"bool","DEFAULT":1.0}]}*/
void main() { gl_FragColor = vec4(a ? 1.0 : 0.2, b ? 0.4 : 1.0, c || !d ? 1.0 : 0.6, 1.0); }
""",
    "fields.fs": """/*{"ISFVSN":2.1,"VSN":"3","DESCRIPTION":"one","DESCRIPTION":"two",
 "KEYWORDS":["wash"],
 "INPUTS":[{"NAME":"tone","TYPE":"float","DEFAULT":0.4,"IDENTITY":0,
  "UNIT":"stop"},{"NAME":"kind","TYPE":"long","VALUES":[1,1],"LABELS":["One","Also one"],"DEFAULT":1,"IDENTITY":1}],
 "PASSES":[{"TARGET":"halved","WIDTH":"$WIDTH/2","DESCRIPTION":"small"},{"DESCRIPTION":"the output","FLOAT":true,
  "NOTE":1}]}*/
void main() { gl_FragColor = PASSINDEX == 0 ? vec4(tone, float(kind) * 0.2, 0.0, 1.0) : IMG_THIS_NORM_PIXEL(halved); }
""",
    # The last pass keeps its own picture, so it has to be drawn into its target first.
    "last.fs": """/*{"ISFVSN":"2","PASSES":[{"TARGET":"tone"},{"TARGET":"history","PERSISTENT":1,"FLOAT":1}]}*/
void main() { gl_FragColor = PASSINDEX == 0 ? vec4(10.0 / 255.0, 0.2, 0.0, 0.0)
    : vec4(IMG_THIS_PIXEL(history).r + IMG_THIS_PIXEL(tone).r, IMG_THIS_PIXEL(tone).g, 0.0, 1.0); }
""",
    "small.fs": """/*{"ISFVSN":"2","PASSES":[{"TARGET":"shrunk","WIDTH":"$WIDTH/2","HEIGHT":"$HEIGHT/2"}]}*/
void main() { gl_FragColor = vec4(RENDERSIZE / 255.0, 0.0, 1.0); }
""",
    # The vertex shader sends a place of its own.
    "bend.fs": """/*{"ISFVSN":"2","INPUTS":[{"NAME":"inputImage","TYPE":"image"},{"NAME":"turn","TYPE":"bool","DEFAULT":1}]}*/
#if __VERSION__ <= 120
varying vec2 place;
#else
in vec2 place;
#endif
void main() { gl_FragColor = IMG_NORM_PIXEL(inputImage, place); }
""",
    "bend.vs": """#if __VERSION__ <= 120
varying vec2 place;
#else
out vec2 place;
#endif
void main() {
    isf_vertShaderInit();
    place = vec2(turn ? 1.0 - vv_FragNormCoord.x : 0.0, isf_FragNormCoord.y);
}
""",
    # The vertex shader moves the corners. What they leave free is transparent, also in the sixth picture.
    "corners.fs": """/*{"ISFVSN":"2","INPUTS":[{"NAME":"inputImage","TYPE":"image"}]}*/
void main() { gl_FragColor = IMG_THIS_PIXEL(inputImage); }
""",
    "corners.vs": """void main() { isf_vertShaderInit(); gl_Position.x *= 0.5; }
""",
    "photo.fs": """/*{"ISFVSN":"2","IMPORTED":{"card":{"PATH":"card.png"}}}*/
void main() { gl_FragColor = _card_imgRect.zw == IMG_SIZE(card) ? IMG_THIS_PIXEL(card) : vec4(0.0); }
""",
    # Refused, with the reason.
    "bad_corner.fs": """/*{"ISFVSN":"2"}*/
void main() { gl_FragColor = vec4(1.0); }
""",
    "bad_corner.vs": """void main() {
    missingCorner();
}
""",
    "bad_flag.fs": """/*{"ISFVSN":"2",
 "INPUTS":[{"NAME":"a","TYPE":"bool","DEFAULT":2}]}*/
void main() { gl_FragColor = vec4(1.0); }
""",
    "linked.fs": """/*{"ISFVSN":"2"}*/
void main() { gl_FragColor = vec4(1.0); }
""",
    "old.fs": """/*{"INPUTS":[]}*/
void main() { gl_FragColor = vec4(1.0); }
""",
}


def card_pixel(x, y):
    return (x * 4, y * 8, 255 - x, 255)


def squeezed(x, y):
    """The picture at half its width. Each pixel lies between two of the source."""
    return (2 * (x - 16) + 0.5, y, 200 - y, 254.5 - 2 * (x - 16)) if 16 <= x < 48 else (0, 0, 0, 0)


OWN_LOOKS = {
    "flags.fs": lambda x, y: (51, 102, 153, 255),
    "fields.fs": lambda x, y: (102, 51, 0, 255),
    "last.fs": lambda x, y: (60, 51, 0, 255),
    "small.fs": lambda x, y: (32, 16, 0, 255),
    "bend.fs": lambda x, y: source_pixel(63 - x, y),
    "corners.fs": squeezed,
    "photo.fs": card_pixel,
}
OWN_IGNORED = ["KEYWORDS (line 2)", "UNIT (line 4)", "NOTE (line 6)"]
OWN_REFUSED = {
    "bad_corner.fs": ["1:2", "missingCorner"], "bad_flag.fs": ["ISF line 2", "expected boolean"],
    "linked.fs": ["regular file"], "old.fs": ["ISF line 1", "ISF 1 file"],
}


def write_card(path):
    def chunk(kind, data):
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    rows = b"".join(b"\0" + bytes(v for x in range(WIDTH) for v in card_pixel(x, y)) for y in range(HEIGHT))
    with open(path, "xb") as out:
        out.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", WIDTH, HEIGHT, 8, 6, 0, 0, 0)))
        out.write(chunk(b"IDAT", zlib.compress(rows)) + chunk(b"IEND", b""))


def own(host, probe, folder):
    for name, text in OWN.items():
        with open(os.path.join(folder, name), "x", encoding="utf8") as out:
            out.write(text)
    write_card(os.path.join(folder, "card.png"))
    os.symlink("bend.vs", os.path.join(folder, "linked.vs"))
    rows = {r["file"]: r for r in scan(host, folder, [("photo.fs", "card.png")])}
    faults = []
    for leaf, wanted in OWN_LOOKS.items():
        row = rows[leaf]
        if not row["loaded"]:
            faults.append(f"{leaf} was refused: {row['detail']}")
            continue
        pixels, why = look(probe, host, folder, leaf, row["info"]["role"], images=["card.png"] if leaf == "photo.fs" else [])
        why = why or differs(pixels, wanted)
        if why:
            faults.append(f"{leaf}: {why}")
        else:
            print(f"loaded and drawn as expected\t{leaf}")
    listed = rows["fields.fs"]["loaded"] and rows["fields.fs"]["info"].get("ignored")
    if listed != OWN_IGNORED:
        faults.append(f"fields.fs: the fields without effect are {listed}, expected {OWN_IGNORED}")
    for leaf, words in OWN_REFUSED.items():
        row = rows[leaf]
        if row["loaded"] or not all(w in row["detail"] for w in words):
            faults.append(f"{leaf}: expected a refusal with {words}, got {row['detail'] or 'a loaded file'}")
        else:
            print(f"refused as expected\t{leaf}\t{plain(row['detail'])}")
    return faults


def plain(text):
    return "".join(c if " " <= c <= "~" else " " for c in text)[:300]


def checker(x, y):
    even_x, even_y = (x + 0.5) / 16 % 2 < 1, (HEIGHT - y - 0.5) / 16 % 2 < 1
    return (255, 255, 255, 255) if even_x != even_y else (0, 0, 0, 255)


def gradient(x, y):
    amount = 2 * (0.5 + (x + 0.5) / WIDTH) % 2
    return mixed((1, 0.75, 0, 1), (0, 0.25, 0.75, 1), amount if amount < 1 else 2 - amount)


def inverted(x, y):
    r, g, b, a = source_pixel(x, y)
    return (255 - r, 255 - g, 255 - b, a)


# Files of the set by their authors' own description, with the values that their headers start with.
KNOWN_LOOKS = {
    "Solid Color.fs": lambda x, y: (255, 0, 0, 255),
    "Checkerboard.fs": checker,
    "Linear Gradient.fs": gradient,
    "Color Invert.fs": inverted,
    "RGB Invert.fs": inverted,
    "Mirror.fs": lambda x, y: source_pixel(min(x, 63 - x), y),
    "Flip V.fs": lambda x, y: source_pixel(x, 31 - y),
    "Show Alpha.fs": lambda x, y: (255 - x, 255 - x, 255 - x, 255),
    "Channel Slide.fs": source_pixel,
    "Fade.fs": source_pixel,
}
# The set at github.com/vidvox/ISF-Files, commit 395072d48b3ce7351ccb20a5fda54470591324df.
WHOLE_SET = 327
# How many of them load. Until a run has given this number, no run over a set gives a verdict.
WHOLE_SET_LOADED = None


def regular(path):
    return stat.S_ISREG(os.lstat(path).st_mode)


def digest(source):
    """One number for the shaders and pictures of a set, so that two scripts can say that they read the same bytes."""
    whole = hashlib.sha256()
    for name in sorted(n for n in os.listdir(source) if regular(os.path.join(source, n))):
        with open(os.path.join(source, name), "rb") as file:
            whole.update(hashlib.sha256(name.encode()).digest() + hashlib.sha256(file.read()).digest())
    return whole.hexdigest()


def published(host, probe, work, source):
    names = sorted(n for n in os.listdir(source) if n.endswith(".fs") and regular(os.path.join(source, n)))
    if not names:
        sys.exit(f"FAIL there is no .fs file in {source}")
    print("the set:", len(names), "shaders, sha256", digest(source))
    rows, places = [], {}
    for start in range(0, len(names), FILES_PER_SCAN):
        folder = os.path.join(work, f"part{start // FILES_PER_SCAN}")
        os.mkdir(folder)
        images = []
        for name in names[start:start + FILES_PER_SCAN]:
            places[name] = (folder, [])
            wanted = [name, name[:-3] + ".vs"]
            with open(os.path.join(source, name), "rb") as file:
                header = file.read(1 << 20).split(b"*/")[0].decode("utf8", "replace")
            if '"IMPORTED"' in header:
                pictures = sorted(set(re.findall(r'"PATH"\s*:\s*"(?:\./)?([\w. -]+\.(?:png|jpe?g))"', header)))
                places[name] = (folder, pictures)
                images += [(name, p) for p in pictures]
                wanted += pictures
            for leaf in wanted:
                path = os.path.join(source, leaf)
                if os.path.lexists(path) and regular(path):
                    shutil.copyfile(path, os.path.join(folder, leaf))
        rows += scan(host, folder, images)
    for row in rows:
        print("loaded" if row["loaded"] else "refused", plain(row["file"]), plain(row["detail"]), sep="\t")
    loaded = [r for r in rows if r["loaded"]]
    print(f"{len(loaded)} of {len(rows)} files loaded")
    faults = []
    if not loaded:
        faults.append("no file loaded")
    if len(rows) == WHOLE_SET and WHOLE_SET_LOADED and len(loaded) < WHOLE_SET_LOADED:
        faults.append(f"{len(loaded)} files loaded, and it was {WHOLE_SET_LOADED}")
    seen = 0
    for row in rows if probe != "-" else []:
        wanted = KNOWN_LOOKS.get(row["file"])
        if not wanted:
            continue
        seen += 1
        folder, pictures = places[row["file"]]
        if not row["loaded"]:
            faults.append(f"{row['file']} has a known look and was refused")
            continue
        pixels, why = look(probe, host, folder, row["file"], row["info"]["role"], images=pictures)
        why = why or differs(pixels, wanted)
        if why:
            faults.append(f"{row['file']}: {why}")
        else:
            print(f"drawn as expected\t{row['file']}")
    if probe != "-" and len(rows) == WHOLE_SET and seen < 10:
        faults.append(f"only {seen} files with a known look")
    return faults


def main():
    if len(sys.argv) not in (5, 6) or sys.argv[1] != ("own" if len(sys.argv) == 5 else "set"):
        sys.exit(__doc__)
    host, probe, work = sys.argv[2:5]
    with tempfile.TemporaryDirectory(prefix="isf-", dir=os.path.realpath(work)) as folder:
        faults = own(host, probe, folder) if len(sys.argv) == 5 else published(host, probe, folder, sys.argv[5])
    for fault in faults:
        print("FAIL", plain(fault))
    if not faults and len(sys.argv) == 6 and not WHOLE_SET_LOADED:
        print("NO VERDICT: isf_published.py does not have the number of files that must load, WHOLE_SET_LOADED")
        sys.exit(75)
    sys.exit(1 if faults else 0)


if __name__ == "__main__":
    main()
