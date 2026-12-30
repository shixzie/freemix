"""What the parts of presentation_input.sh share. Python's own library is enough for all of it."""
import glob, json, os, secrets, subprocess, time, types, zipfile

import data_daemon

RUN, BIN = os.environ["RUN"], os.environ["FM_BIN"]


def fail(why): print("FAIL " + why); raise SystemExit(1)
def passed(what): print("PASS " + what, flush=True)


# data_daemon.Daemon wants the test it belongs to
p = types.SimpleNamespace(RUN=RUN, fail=fail, passed=passed, daemons=[], said=[], SECRETS={}, keys={r: secrets.token_hex(32) for r in ("operator", "viewer", "admin")})
os.makedirs(RUN + "/tmp"); TMP = {"TMPDIR": RUN + "/tmp"}  # where converters work


def saved(bundle, number):
    """The pictures of a slideshow input as the project names them."""
    with open(bundle + "/project.json") as f: show = json.load(f)
    found = []

    def seek(node, owner=None):
        if isinstance(node, dict):
            at = node.get("id", owner); at = at.get("value") if isinstance(at, dict) else at
            if "asset_uri" in node and at == number: found.append(bundle + "/assets/" + node["asset_uri"][len("asset://"):])
            for v in node.values(): seek(v, at)
        elif isinstance(node, list):
            for v in node: seek(v, owner)
    seek(show); return found


def left_behind(when):
    end = time.monotonic() + 3
    while time.monotonic() < end:
        rows = [r for r in subprocess.run(["ps", "-eo", "pid,args"], capture_output=True, text=True).stdout.splitlines() if "freemix-deck-" in r]
        files = os.listdir(RUN + "/tmp")
        if not rows and not files: return
        time.sleep(0.1)
    fail("%s left %r and %r" % (when, rows, files))


def refused(name, path, wanted, limit, extra=()):
    """The daemon must not start, must say why without the path, and must leave the project and the machine clean."""
    bundle = "%s/refused-%s.freemix" % (RUN, name); began = time.monotonic()
    env = {k: v for k, v in os.environ.items() if not k.startswith("FREEMIX")}; env.update({"FREEMIX_%s_TOKEN" % r.upper(): k for r, k in p.keys.items() if r != "admin"}); env.update(TMP, HOME=RUN + "/home"); env.update(extra)
    port = data_daemon.free_ports(1)[0]
    try: r = subprocess.run([BIN + "/freemixd", "serve", bundle, "--native-media", "--port", str(port), "--presentation", "40=" + path], capture_output=True, text=True, env=env, timeout=limit)
    except subprocess.TimeoutExpired: fail("%s: no answer in %d s" % (name, limit))
    said = [l for l in r.stderr.splitlines() if "presentation: " in l]
    if r.returncode != 1 or not said or wanted not in said[0]: fail("%s: exit %d, %s" % (name, r.returncode, r.stderr[-600:]))
    if path in r.stderr or RUN in said[0]: fail("%s: the message shows a path: %s" % (name, said[0]))
    if glob.glob(bundle + "/assets/decks/*"): fail("%s left pages in the project" % name)
    left_behind(name); return said[0].split("presentation: ", 1)[1], time.monotonic() - began


def page(d, number, *more):
    """Asks again while the pages are being loaded: just after the start the daemon refuses with "the pages are not ready yet"."""
    ask, end = ("page", str(number), "show", *more, "--json"), time.monotonic() + 60
    while time.monotonic() < end:
        said = d.feed(*ask, key="operator", ok=False)
        if said.strip(): return json.loads(said)
        time.sleep(0.2)
    return json.loads(d.feed(*ask, key="operator"))


def end_daemons():
    for d in p.daemons:
        if d.child.poll() is None: d.child.kill(); d.child.wait()


def make_many(path, count):
    ids = "".join('<p:sldId id="%d" r:id="r%d"/>' % (300 + i, i) for i in range(1, count + 1))
    rels = "".join('<Relationship Id="r%d" Type="http://x/slide" Target="slides/slide%d.xml"/>' % (i, i) for i in range(1, count + 1))
    with zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        z.writestr("ppt/presentation.xml", '<p:presentation><p:sldIdLst>%s</p:sldIdLst><p:sldSz cx="4000" cy="3000"/></p:presentation>' % ids)
        z.writestr("ppt/_rels/presentation.xml.rels", "<Relationships>%s</Relationships>" % rels)
        for i in range(1, count + 1): z.writestr("ppt/slides/slide%d.xml" % i, "<p:sld><p:cSld><p:spTree/></p:cSld></p:sld>")


def make_bomb(path, good):
    """A deck with one slide grown to 2 GiB of spaces, which pack into 2 MiB."""
    with zipfile.ZipFile(good) as src, zipfile.ZipFile(path, "w", zipfile.ZIP_DEFLATED) as z:
        for name in src.namelist():
            if name != "ppt/slides/slide1.xml": z.writestr(name, src.read(name)); continue
            with z.open(name, "w", force_zip64=True) as out:
                for _ in range(2048): out.write(b" " * (1 << 20))
                out.write(src.read(name))
