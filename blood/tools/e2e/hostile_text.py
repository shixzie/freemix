"""Text that is cut or lowercased by bytes, one case for one daemon: hostile_text.py CASE CONTROL_PORT DAEMON VMIX_HTTP STATUS VMIX HTTP"""
import json, os, socket, subprocess, sys, time, urllib.request
import hostile_wire as wire

case, port, daemon, vmix, status = sys.argv[1], int(sys.argv[2]), int(sys.argv[3]), int(sys.argv[4]), int(sys.argv[5])
lines, http = int(sys.argv[6]), int(sys.argv[7])
admin = os.environ["ADMIN"]


def alive():
    try:
        return open("/proc/%d/stat" % daemon).read().rsplit(")", 1)[1].split()[0] not in "ZX"
    except OSError:
        return False


def frame():
    ask = urllib.request.Request("http://127.0.0.1:%d/api/status" % http, headers={"Authorization": "Bearer " + os.environ["VIEWER"]})
    return json.load(urllib.request.urlopen(ask, timeout=5))["frame"]


def verdict(how, answered=True):
    """Passes only when the daemon lives and has answered: silence proves nothing."""
    time.sleep(0.5)
    ok = alive()
    if ok and not answered:
        print("FAIL %s (no proof): the daemon lives but did not answer: %s" % (case, how))
        sys.exit(2)
    if ok:
        first = frame()
        time.sleep(1)
        moved = frame() - first
        how = "%d frames in the next second; %s" % (moved, how)
        ok = moved >= 20
        if not ok:
            print("FAIL %s: the show stands still: %s" % (case, how))
            sys.exit(3)
    print("%s %s: %s%s" % ("PASS" if ok else "FAIL", case, "" if ok else "the daemon ended; ", how))
    sys.exit(0 if ok else 1)


def web(at, head):
    with socket.create_connection(("127.0.0.1", at), timeout=10) as s:
        s.sendall(head.encode())
        try:
            return s.recv(300).split(b"\r\n")[0].decode() or "closed without an answer"
        except OSError as error:
            return type(error).__name__


def vmix_line(text):
    """One command on the vMix port, which asks for no sign-in, and its answer."""
    with socket.create_connection(("127.0.0.1", lines), timeout=10) as s:
        s.settimeout(5)
        heard = s.recv(300)
        s.sendall(text.encode() + b"\r\n")
        try:
            while b"FUNCTION" not in heard:
                part = s.recv(300)
                if not part: break
                heard += part
        except OSError as error:
            return type(error).__name__
        return heard.decode(errors="replace").strip().replace("\r\n", " | ")


def cli(method, args, project=None):
    project = project or args.get("project")
    pinned = ["--project", project, "--grant", "edit,graphics-read"] if project else []
    run = subprocess.run([os.environ["FM_BIN"] + "/freemix-cli", "agent", "call", method, json.dumps(args), "--control", "127.0.0.1:%d" % port] + pinned,
                         env={"FREEMIX_CONTROL_TOKEN": admin, "PATH": os.environ["PATH"]}, capture_output=True, text=True, timeout=30)
    try:
        return json.loads(run.stdout if run.returncode == 0 else run.stderr)
    except ValueError:
        return {"exit": run.returncode, "text": (run.stdout + run.stderr)[-300:]}


def guard(key):
    show = cli("show.get", {})
    if "project" not in show:
        sys.exit("FAIL %s: show.get answered %s" % (case, json.dumps(show)[:400]))
    return {"project": show["project"], "log": show["log"], "revision": show["revision"], "retryKey": key}


if case.startswith("header"):
    how = web(status if case == "header-status" else vmix, "GET /health HTTP/1.1\r\nHost: 127.0.0.1\r\nX-Café: 1\r\n\r\n")
    verdict(how, how.startswith("HTTP/"))
if case.startswith("vmix"):
    how = vmix_line({"vmix-path": "FUNCTION AddInput Value=Video|C:\\Vidéos\\clip.mp4", "vmix-effect": "FUNCTION SetTransitionEffect1 Value=Fondu enchaîné"}[case])
    verdict(how, "FUNCTION" in how)
if case.startswith("playlist"):
    text = {"playlist-path": "#EXTM3U\nC:\\États.mp4\n", "playlist-title": "#EXTM3U\n#EXTINF:3,\\日\nclip.mp4\n", "playlist-sound": "#EXTM3U\nclip.mp4\n"}[case]
    said = cli("show.get", {})
    try:
        c = wire.Control(port, admin)
        c.told(1.0)
        c.command({"ListEdit": {"operation": {"input": 90, "operation": {"ImportM3u": {"text": text, "folder": "", "index": None}}}}}, revision=int(said["revision"]), wait=0)
        heard = c.told(3.0)
        how = "; ".join("%s %s" % (k, json.dumps(b, ensure_ascii=False)[:260]) for k, b in heard if k != "AudioMeters")
    except wire.Gone as error:
        how, heard = "closed: %s" % error, []
    verdict(how or "nothing said", any('"h1"' in json.dumps(b) for k, b in heard))
if case.startswith("drawing"):
    fresh = guard("hostile-new")
    made = cli("designs.create", dict(fresh, title="91", name="Drawn", preset="lower_third", width=640, height=360))
    rows = cli("designs.elements", {"title": "91", "offset": 0, "at": str(made.get("revision"))}, fresh["project"])
    element = next((v[0] for v in rows.values() if isinstance(v, list) and v), None)
    if element is None:
        sys.exit("FAIL %s: no title to draw in: %s %s" % (case, json.dumps(made)[:300], json.dumps(rows)[:300]))
    look = {"drawing-sound": "fill='#abc'", "drawing-colour": "fill='#abé'", "drawing-long": "fill='#abcdeéf'", "drawing-filter": "filter='drop-shadow(é(1) 2)'"}[case]
    svg = "<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 9 9'><rect width='9' height='9' %s/></svg>" % look
    said = cli("designs.putElement", dict(guard("hostile-1"), title="91", definition=dict(element, content={"kind": "drawing", "svg": svg})))
    verdict(json.dumps(said, ensure_ascii=False)[:300], "text" not in said)
sys.exit("FAIL no case " + case)
