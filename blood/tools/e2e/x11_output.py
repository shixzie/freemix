"""What is on the X screen, for x11_output.sh. The picture is the root window as the server has it."""
import json, os, struct, subprocess, sys, time, urllib.request
from Xlib import X, XK, display
from Xlib.ext import xfixes, xtest

WIDTH, HEIGHT = 1600, 600
INPUTS = {2: (200, 40, 40), 3: (40, 200, 40)}  # the coloured cameras of a new show
BLACK = (0, 0, 0)

def screen(d):
    """Rows of blue, green, red and an unused byte."""
    data = d.screen().root.get_image(0, 0, WIDTH, HEIGHT, X.ZPixmap, 0xFFFFFFFF).data
    assert len(data) == WIDTH * HEIGHT * 4, "the screen has %d bytes" % len(data)
    return data

def block(data, x, y, w, h):
    """The one colour of a rectangle, or None if it has several."""
    first = data[(y * WIDTH + x) * 4:(y * WIDTH + x) * 4 + 3]
    row = data[(y * WIDTH + x) * 4:(y * WIDTH + x) * 4 + 4] * w
    for line in range(y, y + h):
        if data[(line * WIDTH + x) * 4:(line * WIDTH + x + w) * 4] != row: return None
    return first[2], first[1], first[0]

def program(d, area, number):
    """16:9 in the middle of `area` = (x, w), exact to the pixel, with black above and below."""
    x, w = area
    tall = w * 9 // 16
    if tall > HEIGHT:  # as high as the screen, black at the sides
        wide = HEIGHT * 16 // 9
        return number_of(block(d, x + (w - wide) // 2 + 1, 0, wide - 2, HEIGHT)) == number and \
            block(d, x, 0, (w - wide) // 2 - 1, HEIGHT) == BLACK and block(d, x + w - (w - wide) // 2 + 1, 0, (w - wide) // 2 - 1, HEIGHT) == BLACK
    top = (HEIGHT - tall) // 2
    return number_of(block(d, x, top, w, tall)) == number and block(d, x, 0, w, top) == BLACK and block(d, x, top + tall, w, HEIGHT - top - tall) == BLACK

def number_of(colour):
    for number, want in INPUTS.items():
        if colour and all(abs(a - b) <= 1 for a, b in zip(colour, want)): return number
    return None

ONE, LEFT, RIGHT = (0, 1600), (0, 800), (800, 800)

def seen(data, what):
    kind, _, number = what.partition(":")
    number = int(number or 0)
    if kind == "one": return program(data, ONE, number)
    if kind == "left": return program(data, LEFT, number)
    if kind == "right": return number_of(block(data, 800, 0, 800, HEIGHT)) == number  # stretched
    if kind == "small":  # the output fills a mode of 1024x576, and the desktop beside it is untouched
        bare = open(os.environ["FM_WORK"] + "/bare", "rb").read()
        beside = all(data[(y * WIDTH + 1024) * 4:(y + 1) * WIDTH * 4] == bare[(y * WIDTH + 1024) * 4:(y + 1) * WIDTH * 4] for y in range(HEIGHT))
        return number_of(block(data, 0, 0, 1024, 576)) == number and beside
    if kind == "bare": return data == open(os.environ["FM_WORK"] + "/bare", "rb").read()
    raise SystemExit("what is " + what)

def wait(d, limit, wanted):
    began = time.monotonic()
    while True:
        data = screen(d)
        missing = [w for w in wanted if not seen(data, w)]
        if not missing: return time.monotonic() - began
        if time.monotonic() - began > limit:
            print("   not on the screen: %s; colours in the middle: %s and %s" % (missing, data[(300 * WIDTH + 400) * 4:][:3][::-1].hex(), data[(300 * WIDTH + 1200) * 4:][:3][::-1].hex()), file=sys.stderr)
            sys.exit(1)
        time.sleep(0.005)

def post(path, body):
    request = urllib.request.Request("http://127.0.0.1:%s%s" % (os.environ["HTTP_PORT"], path), json.dumps(body).encode(),
                                     {"Authorization": "Bearer " + os.environ["OPERATOR"], "Content-Type": "application/json"})
    with urllib.request.urlopen(request, timeout=10) as answer: assert answer.status == 200

def behind():
    """Frames that the show has left out so far, and those that it ran when the next one was already due, by the daemon's
    own count. Together: the frames by which it was behind."""
    got = subprocess.run([os.environ["FM_BIN"] + "/freemix-cli", "remote", os.environ["CONTROL"], "stats", "--json"], capture_output=True, text=True, timeout=30,
                         env=dict(os.environ, FREEMIX_CONTROL_TOKEN=os.environ["VIEWER"]))
    if got.returncode: sys.exit("stats: " + got.stderr[-300:])
    rows = {r["metric"]: r.get("value") for r in json.loads(got.stdout)["rows"]}
    return int(rows["show.skipped"]), int(rows["show.late"])

def cuts(d, count):
    """Program and Preview change places. The time runs from before the command until the whole screen is right."""
    rate = json.load(open(os.environ["BUNDLE"] + "/project.json"))["project"]["settings"]["frame_rate"]
    frame = 1000.0 * rate["den"] / rate["num"]
    times, excused = [], []
    for i in range(count):
        on_air, next_one = (3, 2) if i % 2 == 0 else (2, 3)
        before = sum(behind())
        began = time.monotonic()
        post("/api/switch/cut", {"idempotency_key": "x11-%d-%d" % (os.getpid(), i)})
        wait(d, 5, ["left:%d" % on_air, "right:%d" % next_one])
        times.append((time.monotonic() - began) * 1000)
        excused.append(times[-1] - (sum(behind()) - before) * frame)
    times.sort()
    excused.sort()
    print("   %d cuts, command to screen: median %.0f ms, slowest %.0f ms" % (count, times[len(times) // 2], times[-1]))
    # Two frames of the show, one of the screen, and the time to read the screen back twice.
    if times[len(times) // 2] > 250:
        # Not judged only if the time by which the show itself was behind is all that is too much.
        print("   without the time by which the show was behind: median %.0f ms" % excused[len(excused) // 2])
        sys.exit(75 if excused[len(excused) // 2] <= 250 else 1)

def cursor(d, x, y):
    d.xfixes_query_version()
    root = d.screen().root
    root.warp_pointer(x, y)
    d.sync()
    time.sleep(0.2)
    at = root.query_pointer()
    assert (at.root_x, at.root_y) == (x, y), "the pointer is not there"
    picture = d.xfixes_get_cursor_image(root)
    return sum(1 for pixel in picture.cursor_image if pixel >> 24)

def main():
    what, rest = sys.argv[1], sys.argv[2:]
    if what == "behind":  # asks the daemon only, also while there is no X server
        print("%d %d" % behind())
        return
    d = display.Display()
    if what == "keep": open(rest[0], "wb").write(screen(d))
    elif what == "wait": print("   after %.2f s" % wait(d, float(rest[0]), rest[1:]))
    elif what == "cuts": cuts(d, int(rest[0]))
    elif what == "cursor":
        count = cursor(d, int(rest[0]), int(rest[1]))
        print("   the pointer has %d visible pixels" % count)
        sys.exit((count > 0) != (rest[2] == "seen"))
    elif what == "escape":
        for kind in (X.KeyPress, X.KeyRelease): xtest.fake_input(d, kind, d.keysym_to_keycode(XK.XK_Escape))
        for kind in (X.ButtonPress, X.ButtonRelease): xtest.fake_input(d, kind, 1)
        d.sync()
    elif what == "window":  # the id of an output's window
        print([w.id for w in d.screen().root.query_tree().children if w.get_wm_name() == "FreeMix Display Output " + rest[0]])
    elif what == "close":  # as another program could: destroys the window at x = 0, or ends its connection
        for window in d.screen().root.query_tree().children:
            if window.get_wm_name() == "FreeMix Display Output 1":
                window.destroy() if rest[0] == "destroy" else window.kill_client()
                d.sync()
                return
        sys.exit("no window of an output")
    elif what == "program":  # the picture of the web monitor beside that of the screen
        raw = open(rest[0], "rb").read()
        data, off = screen(d), 0
        for y in range(0, 450, 9):
            for x in range(0, 800, 10):
                here, there = data[((75 + y) * WIDTH + x) * 4:][:3][::-1], raw[(y * 800 + x) * 3:][:3]
                off += sum(abs(a - b) for a, b in zip(here, there)) / 3
        off /= 50 * 80
        print("   the screen and the monitor differ by %.1f of 255 on average" % off)
        sys.exit(off > 6)
    else: sys.exit("what is " + what)

main()
