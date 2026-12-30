"""The steps of converter_wall.sh. Only Python's own library."""
import atexit, glob, http.server, json, os, secrets, socket, subprocess, sys, threading, time, types, zipfile

import data_daemon

RUN, BIN = os.environ["RUN"], os.environ["FM_BIN"]
SHOWN = os.path.dirname(RUN) + "/shown"
WORD = json.dumps({"profile": "Converter", "written": [RUN], "shown": [SHOWN]})


def fail(why): print("FAIL " + why); raise SystemExit(1)
def passed(what): print("PASS " + what, flush=True)


p = types.SimpleNamespace(RUN=RUN, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})


@atexit.register
def end_daemons():
    """However this script ends."""
    for d in p.daemons:
        if d.child.poll() is None: d.child.kill(); d.child.wait()


class Web(http.server.BaseHTTPRequestHandler):
    asked = []
    def do_GET(self): Web.asked.append(self.path); self.send_response(404); self.send_header("Content-Length", "0"); self.end_headers()
    do_HEAD = do_OPTIONS = do_PROPFIND = do_GET
    def log_message(self, *_): pass


web = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Web)
threading.Thread(target=web.serve_forever, daemon=True).start()

OFFICE = "urn:oasis:names:tc:opendocument:xmlns:"
NAMES = " ".join('xmlns:%s="%s"' % row for row in (("office", OFFICE + "office:1.0"), ("draw", OFFICE + "drawing:1.0"), ("text", OFFICE + "text:1.0"),
                                                  ("svg", OFFICE + "svg-compatible:1.0"), ("style", OFFICE + "style:1.0"), ("fo", OFFICE + "xsl-fo-compatible:1.0"), ("xlink", "http://www.w3.org/1999/xlink")))


def deck(path, pages, link=None, font=None):
    """An ODP of text slides; the first one shows the picture at `link`. `font` is for all the text."""
    kind = "application/vnd.oasis.opendocument.presentation"; body = ""
    style = '<office:automatic-styles><style:style style:name="T" style:family="text"><style:text-properties fo:font-family="\'%s\'"/></style:style></office:automatic-styles>' % font if font else ""
    for n in range(pages):
        body += '<draw:page draw:name="p%d" draw:master-page-name="M"><draw:frame svg:width="20cm" svg:height="3cm" svg:x="2cm" svg:y="2cm"><draw:text-box><text:p><text:span text:style-name="T">Slide %d</text:span></text:p></draw:text-box></draw:frame>' % (n, n + 1)
        if link and n == 0: body += '<draw:frame svg:width="5cm" svg:height="5cm" svg:x="2cm" svg:y="8cm"><draw:image xlink:href="%s" xlink:type="simple" xlink:show="embed" xlink:actuate="onLoad"/></draw:frame>' % link
        body += "</draw:page>"
    with zipfile.ZipFile(path, "w") as z:
        z.writestr("mimetype", kind)
        z.writestr("META-INF/manifest.xml", '<?xml version="1.0"?><manifest:manifest xmlns:manifest="%smanifest:1.0"><manifest:file-entry manifest:full-path="/" manifest:media-type="%s"/><manifest:file-entry manifest:full-path="content.xml" manifest:media-type="text/xml"/><manifest:file-entry manifest:full-path="styles.xml" manifest:media-type="text/xml"/></manifest:manifest>' % (OFFICE, kind))
        z.writestr("content.xml", '<?xml version="1.0"?><office:document-content %s office:version="1.2">%s<office:body><office:presentation>%s</office:presentation></office:body></office:document-content>' % (NAMES, style, body))
        z.writestr("styles.xml", '<?xml version="1.0"?><office:document-styles %s office:version="1.2"><office:automatic-styles><style:page-layout style:name="PM"><style:page-layout-properties fo:page-width="28cm" fo:page-height="21cm"/></style:page-layout></office:automatic-styles><office:master-styles><style:master-page style:name="M" style:page-layout-name="PM"/></office:master-styles></office:document-styles>' % NAMES)


def plain(): return {"LC_ALL": "C.UTF-8", "HOME": RUN, "TMPDIR": RUN, "SAL_USE_VCLPLUGIN": "svp", "PATH": os.environ["PATH"]}
def behind(*words): return [BIN + "/freemix-cli", "confined", WORD, *words]


def convert(name, wall):
    """LibreOffice with a fresh profile and its own defaults, which follow links: only a wall can stop it. Gives what the listener heard."""
    out = "%s/%s" % (RUN, name); os.makedirs(out); Web.asked.clear(); began = time.monotonic()
    words = ["soffice", "-env:UserInstallation=file://%s/profile" % out, "--headless", "--norestore", "--convert-to", "pdf", "--outdir", out, RUN + "/linked.odp"]
    r = subprocess.run(behind(*words) if wall else words, env=plain(), stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
    if r.returncode or not os.path.exists(out + "/linked.pdf"): fail("%s: LibreOffice made no PDF: exit %d, %s" % (name, r.returncode, r.stderr[-600:]))
    return list(Web.asked), time.monotonic() - began


os.makedirs(SHOWN)

# ---- the listener hears a linked picture without the wall, and nothing behind it
deck(RUN + "/linked.odp", 2, "http://127.0.0.1:%d/outside.png" % web.server_port)
heard, took = convert("open", False)
if not any("outside.png" in x for x in heard): fail("LibreOffice does not follow the link even without a wall, so this proves nothing: %r" % heard)
silent, walled = convert("walled", True)
if silent: fail("behind the wall the converter reached the listener: %r" % silent)
passed("a linked picture: %d requests without the wall, none behind it, and both make the PDF (%.1f and %.1f s)" % (len(heard), took, walled))

# ---- a page tool behind it, and what a child of the converter can open
r = subprocess.run(behind("pdftoppm", "-png", "-r", "40", RUN + "/walled/linked.pdf", RUN + "/walled/page"), env=plain(), capture_output=True, text=True, timeout=60)
if r.returncode or len(glob.glob(RUN + "/walled/page-*.png")) != 2: fail("pdftoppm behind the wall: exit %d, %s" % (r.returncode, r.stderr[-400:]))
TRY = """
import socket
for name, family, kind in (("ipv4", 2, 1), ("ipv4-udp", 2, 2), ("ipv6", 10, 1), ("netlink", 16, 3), ("vsock", 40, 1), ("unix", 1, 1)):
    try: socket.socket(family, kind).close(); print(name, "open")
    except OSError as e: print(name, e.errno)
"""
def child(wall):
    words = ["/bin/sh", "-c", '/usr/bin/python3 -I -c "$1"; echo done', "sh", TRY]
    r = subprocess.run(behind(*words) if wall else words, env=plain(), capture_output=True, text=True, timeout=30); return dict(x.split() for x in r.stdout.splitlines() if " " in x), r
free, _ = child(False); held, r = child(True)
if any(free.get(x) != "open" for x in ("ipv4", "ipv4-udp", "netlink", "unix")): fail("the control has no sockets: %r" % free)
if any(held.get(x) != "13" for x in ("ipv4", "ipv4-udp", "ipv6", "netlink", "vsock")) or held.get("unix") != "open": fail("a child of the converter: %r, %s" % (held, r.stderr[-300:]))
passed("a program that the converter starts opens no internet, netlink or VSOCK socket, and still one of this machine")

# ---- a converter that was taken over: files of the account, and programs that listen on this machine
OUT = os.path.dirname(RUN) + "/outside"; os.makedirs(OUT)
KEPT = ("secret", "old", "older", "oldest", "mode", "empty", "owner", "special")
stream = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); stream.bind(OUT + "/stream"); stream.listen(5)
hidden = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM); hidden.bind("\0fm-converter-%d" % os.getpid()); hidden.listen(5)
letters = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM); letters.bind(OUT + "/letters")
TAKEN = """
import ctypes, os, socket, sys
out, run, parent, shown = sys.argv[1:]
def reach(kind, name):
    with socket.socket(socket.AF_UNIX, kind) as s: s.connect(name)
def letter(pair):
    if pair: s, other = socket.socketpair(socket.AF_UNIX, socket.SOCK_DGRAM)
    else: s = socket.socket(socket.AF_UNIX, socket.SOCK_DGRAM)
    s.sendto(b"x", out + "/letters")
def memory():
    libc = ctypes.CDLL(None, use_errno=True)
    made = libc.shmget(0, 4096, 0o1600)
    if made < 0: raise OSError(ctypes.get_errno(), "shmget")
    libc.shmctl(made, 0, None)
def write(path, mode="w"):
    with open(path, mode) as f: f.write("x")
def special():
    # Neither for reading nor for writing: Landlock asks for no right.
    fd = os.open(out + "/special", 3); os.fchmod(fd, 0o666)
def looser():
    # What may be read can still be the account's own, as a font in its home.
    fd = os.open(shown + "/font", os.O_RDONLY); os.fchmod(fd, 0o666); os.close(fd)
def apart(act):
    pid = os.fork()
    if pid == 0:
        try: act()
        except OSError as e: os._exit(e.errno)
        os._exit(0)
    code = os.waitstatus_to_exitcode(os.waitpid(pid, 0)[1])
    if code: raise OSError(code, "in the child")
rows = [("read", lambda: open(out + "/secret").read()), ("list", lambda: os.listdir(out)), ("write", lambda: write(out + "/new")), ("change", lambda: write(out + "/old", "a")),
        ("remove", lambda: os.unlink(out + "/older")), ("move", lambda: os.rename(out + "/oldest", run + "/oldest")), ("temporary", lambda: os.listdir("/tmp")),
        ("environment", lambda: open("/proc/%s/environ" % parent).read()), ("stream", lambda: reach(socket.SOCK_STREAM, out + "/stream")),
        ("abstract", lambda: reach(socket.SOCK_STREAM, "\\0fm-converter-" + parent)), ("letter", lambda: letter(False)), ("pair", lambda: letter(True)), ("memory", memory),
        ("mode", lambda: os.chmod(out + "/mode", 0o666)), ("empty", lambda: os.truncate(out + "/empty", 0)), ("owner", lambda: os.chown(out + "/owner", -1, os.getgid())),
        ("special", special), ("session", lambda: apart(os.setsid)), ("group", lambda: apart(lambda: os.setpgid(0, 0))),
        ("shown", lambda: open(shown + "/font").read()), ("looser", looser), ("blank", lambda: os.close(os.open(shown + "/font", os.O_RDONLY | os.O_TRUNC))),
        ("own", lambda: write(run + "/own")), ("system", lambda: open("/etc/passwd").read())]
for name, act in rows:
    try: act(); print(name, "done")
    except OSError as e: print(name, e.errno)
"""
def taken(wall):
    for path in [OUT + "/" + name for name in KEPT] + [SHOWN + "/font"]:
        with open(path, "w") as f: f.write("kept")
        os.chmod(path, 0o600)
    words = ["/usr/bin/python3", "-I", "-c", TAKEN, OUT, RUN, str(os.getpid()), SHOWN]
    r = subprocess.run(behind(*words) if wall else words, env=plain(), capture_output=True, text=True, timeout=30)
    return dict(x.split() for x in r.stdout.splitlines()), r
free, r = taken(False)
if len(free) != 24 or set(free.values()) != {"done"}: fail("the control cannot do all of it, so this proves nothing: %r, %s" % (free, r.stderr[-400:]))
os.unlink(OUT + "/new"); os.unlink(RUN + "/oldest")
if {os.stat(x).st_mode & 0o777 for x in (OUT + "/mode", SHOWN + "/font")} != {0o666} or os.stat(OUT + "/empty").st_size: fail("the control changes nothing, so this proves nothing")
held, r = taken(True)
if any(held.pop(x, "") != "done" for x in ("own", "system", "shown", "mode", "looser")): fail("the converter cannot use its own folder, what it is shown and the system's files: %r, %s" % (held, r.stderr[-400:]))
# Not permitted, access denied, and for a move between folders that differ in rights also "another device".
if len(held) != 19 or not set(held.values()) <= {"1", "13", "18"}: fail("a converter that was taken over: %r, %s" % (held, r.stderr[-400:]))
# It is told that a mode was changed. That is not so.
now = {x: (os.stat(x).st_size, os.stat(x).st_mode & 0o777) for x in [OUT + "/" + x for x in KEPT] + [SHOWN + "/font"] if os.path.exists(x)}
if len(now) != len(KEPT) + 1 or set(now.values()) != {(4, 0o600)} or os.path.exists(OUT + "/new"): fail("the account's files changed: %r, %r" % (now, os.listdir(OUT)))
passed("a converter that was taken over reads, changes and lists no file of the account, reaches no program that listens on this machine, and stays in its group")

# ---- a right by name, and a word that is none
for word in (json.dumps({"profile": "Converter", "network": True}), json.dumps({"profile": "Converter", "written": [RUN + "/none"]}), "{}", "converter"):
    r = subprocess.run([BIN + "/freemix-cli", "confined", word, "/bin/sh", "-c", "echo ran"], env=plain(), capture_output=True, text=True, timeout=30)
    if r.returncode == 0 or "ran" in r.stdout or not r.stderr.strip(): fail("the confinement %s starts the program: exit %d, %r" % (word, r.returncode, r.stdout))
passed("a confinement that asks for the network, names a folder that is not there, or is none, starts nothing")

# ---- the daemon where namespaces are forbidden
os.makedirs(RUN + "/bin"); os.makedirs(RUN + "/tmp")
with open(RUN + "/bin/unshare", "w") as f: f.write("#!/bin/sh\necho 'unshare: Operation not permitted' >&2\nexit 1\n")
os.chmod(RUN + "/bin/unshare", 0o755)
shut = {"PATH": RUN + "/bin:" + os.environ["PATH"], "TMPDIR": RUN + "/tmp"}
seen, over = {}, threading.Event()


def status(pid):
    rows = dict(x.split(":", 1) for x in open("/proc/%s/status" % pid).read().splitlines() if ":" in x)
    return rows["NoNewPrivs"].strip(), rows["Seccomp"].strip(), int(rows.get("Seccomp_filters", "0"))


def watch():
    """The converters of this run while they work: which rules the kernel says it holds against them."""
    while not over.is_set():
        for at in glob.glob("/proc/[0-9]*/cmdline"):
            try:
                words = open(at, "rb").read().decode(errors="replace").split("\0"); pid = at.split("/")[2]
                name = os.path.basename(words[0])
                if RUN + "/tmp/" in " ".join(words) and name in ("soffice.bin", "pdftoppm"): seen.setdefault(name, set()).add(status(pid))
            except (OSError, KeyError): pass
        time.sleep(0.005)


def waiting(): return {x for x in glob.glob("/tmp/OSL_PIPE_*") + glob.glob("/var/tmp/OSL_PIPE_*") if os.stat(x).st_uid == os.getuid()}


threading.Thread(target=watch, daemon=True).start()
sockets = waiting()
deck(RUN + "/talk.odp", 40); Web.asked.clear()
d = data_daemon.Daemon(p, RUN + "/show.freemix", "--presentation", "40=" + RUN + "/talk.odp", "--presentation", "41=" + RUN + "/linked.odp", extra=shut, wait=200)
over.set(); d.stop()
log = open(d.log).read()    # all that it said is in the file only then
if "40 pages were drawn by the installed converters" not in log or "2 pages were drawn by the installed converters" not in log: fail("the decks were not drawn:\n" + log[-1500:])
if "no network wall" in log: fail("the converters had no network wall:\n" + log[-1500:])
if "from this account's files" in log: fail("the converters had the account's files:\n" + log[-1500:])
if Web.asked: fail("a deck of the daemon reached the listener: %r" % Web.asked)
ours = status("self")[2]
if "soffice.bin" not in seen: fail("LibreOffice was never seen at work, so its rules are unknown: %r" % seen)
for name, rows in seen.items():
    # A process between its start and its exec is not the converter yet, but by then it is confined already.
    if any(row[0] != "1" or row[1] != "2" or row[2] <= ours for row in rows): fail("%s ran without the filter: %r" % (name, rows))
if os.listdir(RUN + "/tmp"): fail("the daemon left %r" % os.listdir(RUN + "/tmp"))
if waiting() - sockets: fail("LibreOffice's sockets stay behind: %r" % (waiting() - sockets))
passed("freemixd without namespaces: both decks are drawn, the kernel holds the filter against %s, and the remark about a missing wall is gone" % " and ".join(sorted(seen)))

# ---- a font that only a setting outside the system's folders names, in a folder that is reached by a link
rows = [x.split("|") for x in subprocess.run(["fc-list", "--format", "%{file}|%{family[0]}|%{style[0]}\\n"], capture_output=True, text=True, timeout=60).stdout.splitlines()]
rows = sorted(x for x in rows if len(x) == 3 and x[0].endswith(".ttf") and x[2] in ("Regular", "Book") and x[1].isascii() and x[1].isprintable())
if not rows: fail("this system has no plain TrueType font to copy")
FONTS, FAMILY = os.path.dirname(RUN) + "/fonts", "Q" + rows[0][1][1:]
os.makedirs(FONTS + "/real/one"); os.makedirs(FONTS + "/conf"); os.symlink(FONTS + "/real", FONTS + "/link")
with open(rows[0][0], "rb") as f: data = f.read()
for name in (rows[0][1], rows[0][1].replace(" ", "")):
    for code in ("ascii", "utf-16-be"): data = data.replace(name.encode(code), ("Q" + name[1:]).encode(code))
with open(FONTS + "/real/one/own.ttf", "wb") as f: f.write(data)
with open(FONTS + "/fonts.conf", "w") as f: f.write('<?xml version="1.0"?>\n<fontconfig><include>/etc/fonts/fonts.conf</include><include>%s/conf</include></fontconfig>\n' % FONTS)
with open(FONTS + "/conf/10-own.conf", "w") as f: f.write('<?xml version="1.0"?>\n<fontconfig><dir>%s/link</dir></fontconfig>\n' % FONTS)
deck(RUN + "/own.odp", 1, font=FAMILY)
# Without the setting the PDF has another font, or this proves nothing.
r = subprocess.run(["soffice", "-env:UserInstallation=file://%s/plain" % RUN, "--headless", "--norestore", "--convert-to", "pdf", "--outdir", RUN, RUN + "/own.odp"], env=plain(), stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=120)
used = subprocess.run(["pdffonts", RUN + "/own.pdf"], capture_output=True, text=True, timeout=30).stdout
if not used.count("\n") > 2 or FAMILY.replace(" ", "") in used: fail("without the setting: exit %d, %s" % (r.returncode, used))
# The page tool of the daemon: it draws only if the font is in the PDF, and if a file of the account is closed to it.
os.makedirs(RUN + "/tools/pages")
with open(RUN + "/tools/pages/pdftoppm", "w") as f:
    f.write('#!/bin/sh\nfor word; do pdf=$last; last=$word; done\npdffonts "$pdf" | grep -q "%s" || exit 7\ncat "%s/secret" >/dev/null 2>&1 && exit 8\nexec /usr/bin/pdftoppm "$@"\n' % (FAMILY.replace(" ", ""), OUT))
os.chmod(RUN + "/tools/pages/pdftoppm", 0o755)
own = dict(shut, FONTCONFIG_FILE=FONTS + "/fonts.conf", FREEMIX_PDFTOPPM=RUN + "/tools/pages/pdftoppm")
d = data_daemon.Daemon(p, RUN + "/fonts.freemix", "--presentation", "42=" + RUN + "/own.odp", extra=own, wait=200)
log = open(d.log).read(); d.stop()
if "1 pages were drawn by the installed converters" not in log or "fontconfig" in log: fail("the deck in a font of its own:\n" + log[-1500:])
passed("a slide is drawn in a font that only a setting outside the system's folders names, and the account's files stay closed")

# ---- doctor says the same
r = subprocess.run([BIN + "/freemix-cli", "doctor", "--json"], env=dict(plain(), PATH=shut["PATH"], FONTCONFIG_FILE=FONTS + "/fonts.conf"), capture_output=True, text=True, timeout=120)
row = [c for c in json.loads(r.stdout)["checks"] if c["check"] in ("slides.wall", "slides.files", "slides.fonts")]
if len(row) != 3 or any(c["state"] != "ok" for c in row): fail("doctor says %r" % row)
passed("doctor: " + "; ".join(c["detail"] for c in row))
