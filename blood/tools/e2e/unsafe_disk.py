"""The cases of unsafe_disk.sh.

"The start tells ... once" is counted as soon as the lines are in the log, while the daemon still runs, and that is meant: it is a claim about the
start alone. Counted after the daemon's end it would also cover the export and the saved surface file, about which it says nothing. A line that
must NOT be there is another matter: it can still be on its way, so it is looked for again after the daemon's end (daemon_log.py)."""
import json, os, shutil, subprocess, sys, time

sys.path.insert(0, "tools/e2e")
import daemon_log
import replay_export as rx
from url_lib import server

WORK, BIN, check = rx.WORK, rx.BIN, rx.check
UNSAFE = "this disk cannot replace a file safely; another program writing the same name at the same moment can lose its file"


def run(*words):
    r = subprocess.run(words, capture_output=True, text=True)
    if r.returncode != 0:
        raise SystemExit(" ".join(words) + ": " + r.stderr)
    return r.stdout.strip()


def mount(kind):
    image, place = f"{WORK}/{kind}.img", f"{WORK}/disk-{kind}"
    os.makedirs(place)
    with open(image, "wb") as f:
        f.truncate(1536 << 20)
    run("mkfs.exfat" if kind == "exfat" else "mkfs.vfat", image)
    if kind == "exfat":
        loop = run("losetup", "-f", "--show", image)
        run("mount.exfat-fuse", "-o", "umask=077", loop, place)
    else:
        loop = ""
        run("mount", "-o", "loop,umask=077", "-t", kind, image, place)
    return place, loop


def can(place):
    """What this disk can do, asked by other means than the daemon's."""
    import ctypes
    a, b = f"{place}/a.a", f"{place}/b.b"
    for p in (a, b):
        with open(p, "w") as f:
            f.write(p)
    libc = ctypes.CDLL(None, use_errno=True)
    yes = libc.renameat2(-100, a.encode(), -100, b.encode(), 2) == 0
    # The exFAT driver for FUSE says yes and renames.
    swaps = yes and os.path.exists(a) and open(a).read() == b
    if yes and not swaps:
        print("  this disk says that it swapped two files, and lost one")
        a = f"{place}/c.c"
        open(a, "w").close()
    os.remove(b)
    try:
        os.link(a, b)
        os.remove(b)
        links = True
    except OSError:
        links = False
    os.remove(a)
    return links, swaps


def daemon(name, out, surface):
    """The rig's own daemon, with its exports and its surface file elsewhere."""
    d = rx.Daemon.__new__(rx.Daemon)
    launch = d.launch
    def moved():
        d.args[d.args.index("--replay-export-dir") + 1] = out
        d.args += ["--control-surface", surface]
        launch()
    d.launch = moved
    d.__init__(name)
    del d.launch
    return d


def case(kind, place):
    links, swaps = can(place)
    print(f"  {kind}: links {links}, swaps {swaps}")
    out, surface = f"{place}/out", f"{place}/desk.jsn"
    os.makedirs(out)
    d = daemon(kind, out, surface)
    wanted = ([] if links or swaps else [f"{out}: {UNSAFE}"]) + ([] if swaps else [f"{place}: {UNSAFE}"])
    said = daemon_log.wait(d.log, *wanted)
    check(f"{kind}: the start tells of the export folder once", said.count(f"{out}: {UNSAFE}") == (0 if links or swaps else 1))
    check(f"{kind}: and of the surface file's folder once", said.count(f"{place}: {UNSAFE}") == (0 if swaps else 1))
    r = d.do("surface", "device", "desk", "Desk One", "operator")
    check(f"{kind}: a device is added", r.returncode == 0, r.stderr[-200:])
    end = time.time() + 10
    while "Desk One" not in open(surface).read() and time.time() < end:
        time.sleep(0.05)
    check(f"{kind}: and is in the surface file", "Desk One" in open(surface).read())
    check(f"{kind}: with nothing left beside it", sorted(os.listdir(place)) == ["desk.jsn", "out"], os.listdir(place))
    r = d.do("replay", "set", "--sources", "101")
    check(f"{kind}: replay records", r.returncode == 0, r.stderr[-200:])
    time.sleep(6)
    end = time.time() + 30
    while d.cli("replay", "capture-last", 5).returncode != 0 and time.time() < end:
        time.sleep(0.3)
    if not check(f"{kind}: an event is captured", d.last.returncode == 0, d.last.stderr[-300:]):
        print(json.dumps(d.status())[:900], open(d.log).read()[-1500:])
        return
    event = max(x["id"] for x in d.status()["events"])
    d.do("reel", "create", "one", f"{event}:101")
    reel = d.status("reel")["reels"][-1]["reel"]
    r = d.do("reel", "export", reel, "/exports/one.mp4", "--wait", "--seconds", "120")
    told = not (links or swaps)
    if kind == "msdos":
        # Its names of 8 and 3 letters have no room for the encoder's partial file. Sticks are mounted as vfat.
        check(f"{kind}: the export is refused and leaves nothing", r.returncode != 0 and not os.listdir(out), r.stderr[-200:])
    else:
        check(f"{kind}: the export is done and its answer tells", r.returncode == 0 and (UNSAFE in r.stdout) == told, r.stdout + r.stderr)
    check(f"{kind}: so does the status", (UNSAFE in d.do("reel", "status").stdout) == told and (d.status("reel").get("unsafe_disk") is True) == told)
    if kind != "msdos":
        check(f"{kind}: the file is whole", len([x for x in rx.pictures(f"{out}/one.mp4") if x]) >= 50, sorted(os.listdir(out)))
    check(f"{kind}: the daemon ends in order", d.stop() == 0)
    said = open(d.log, encoding="utf-8", errors="replace").read()
    for safe, folder in ((links or swaps, out), (swaps, place)):
        if safe:
            check(f"{kind}: nothing was ever said against {folder}", f"{folder}: {UNSAFE}" not in said)
    for tag, text in (("en", UNSAFE), ("es", "este disco no puede sustituir un archivo con seguridad"), ("ar", "لا يستطيع هذا القرص استبدال ملف بأمان")):
        r = subprocess.run([BIN + "/freemix-cli", "--lang", tag, "--locale-dir", "locale", "doctor", "--state-dir", place], capture_output=True, text=True)
        check(f"{kind}: doctor, {tag}", (text in r.stdout) == (not swaps), [x for x in r.stdout.split("\n") if place in x or text[:12] in x])
    check(f"{kind}: doctor leaves nothing", sorted(os.listdir(place)) == ["desk.jsn", "out"], os.listdir(place))


def main():
    os.makedirs(f"{WORK}/music", exist_ok=True)
    mtx = server(WORK, rx.CONFIG)
    cams = [rx.Camera(c) for c in rx.CAMS]
    mounted = []
    try:
        for kind in ("msdos", "vfat", "exfat"):
            if kind == "exfat" and not shutil.which("mount.exfat-fuse"):
                print("  SKIP exfat: mount.exfat-fuse is not here")
                continue
            place, loop = mount(kind)
            mounted.append((place, loop))
            case(kind, place)
    finally:
        for c in cams:
            c.stop()
        mtx.kill()
        for place, loop in mounted:
            subprocess.run(["umount", "-l", place])
            if loop:
                subprocess.run(["losetup", "-d", loop])
    sys.exit(1 if rx.FAILED else 0)


main()
