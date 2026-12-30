"""The run behind projection_slow.sh. Linux only.

usage: projection_slow.py DAEMON SHIM WORK

Two diagnostic windows show Program at 30 pictures a second: slot 1 as it is, slot 2 with projection correction, whose picture
comes from a worker and is painted when the show's thread polls the windows. One client presses SetVolume through the web server,
one press after the other. First the disk is healthy, then every sync of the project's files is held for 2 s, four times.
In each stall the pictures that each window painted are counted over about 1.5 s, from the daemon's own counters.

FAIL: in a stall a window painted less than 80 % of what it painted on the healthy disk. This is judged first, so that nothing
below can excuse it.
NO VERDICT, 75: on the healthy disk a window was below 95 %, so the machine is too slow to tell, or fewer than 5 presses in all
stalls waited 80 ms, so that nothing was tried.
"""
import json, mmap, os, secrets, socket, struct, subprocess, sys, threading, time, urllib.error, urllib.request

DAEMON, SHIM, WORK = sys.argv[1:4]
FPS, STALL, ROUNDS = 30, 2.0, 4
KEY = secrets.token_hex(32)
NOSTALL = os.environ.get("FM_PROJ_NOSTALL") == "1"


def ask(port, path):
    """The answer's body and the moment in the middle of the call."""
    sent = time.monotonic()
    call = urllib.request.Request("http://127.0.0.1:%d%s" % (port, path), headers={"Authorization": "Bearer " + KEY})
    try:
        with urllib.request.urlopen(call, timeout=30) as r: body = r.read()
    except urllib.error.HTTPError as e:
        # A press that waits too long has its own status; a wrong address or a wrong right would test nothing.
        if e.code in (400, 401, 403, 404, 405): raise OSError("%s answered %d" % (path, e.code))
        body = e.read()
    return body, sent, time.monotonic()


def painted(port):
    body, sent, got = ask(port, "/api/media/status")
    rows = {r["slot"]: r["frames"] for r in json.loads(body).get("displays", []) if r["health"] == "Live"}
    # The page is made at the end of the call: presses that were before it have held it up until then.
    return (got, rows) if set(rows) == {1, 2} else None


class Presses(threading.Thread):
    def __init__(self, port):
        super().__init__(daemon=True)
        self.port, self.on, self.took, self.odd = port, True, [], None

    def run(self):
        n = 0
        while self.on:
            n += 1
            try: _, sent, got = ask(self.port, "/api?Function=SetVolume&Input=1&Value=%d" % (20 + n % 60))
            except OSError as e: self.odd = str(e); return
            self.took.append((sent, got - sent))
            # Room for the status call.
            time.sleep(0.005)


def share(port, seconds):
    """What part of the pictures that were due each window has painted."""
    a = painted(port)
    time.sleep(seconds)
    b = painted(port)
    if not a or not b: raise SystemExit("FAIL a window is not live")
    due = (b[0] - a[0]) * FPS
    return {slot: (b[1][slot] - a[1][slot]) / due for slot in (1, 2)}, b[0]


def main():
    root, home = WORK + "/p.freemix", WORK + "/home"
    os.makedirs(home, 0o700, exist_ok=True)
    with open(WORK + "/gate", "wb") as f: f.write(bytes(16))
    hold = open(WORK + "/gate", "r+b")
    gate = mmap.mmap(hold.fileno(), 16)
    with socket.socket() as s:
        s.bind(("127.0.0.1", 0)); port = s.getsockname()[1]
    env = dict(os.environ, HOME=home, FREEMIX_OPERATOR_TOKEN=KEY, FREEMIX_VIEWER_TOKEN=secrets.token_hex(32))
    subprocess.run([DAEMON, "serve", root, "--port", str(port), "--once"], env=env, check=True, timeout=60, stdout=subprocess.DEVNULL, stderr=open(WORK + "/warm", "w"))
    with open(root + "/project.json") as f: doc = json.load(f)
    show = doc["project"]
    show["settings"]["video"]["dims"] = dict(width=320, height=180)
    corners = [dict(x=x, y=y) for y in (0, 180) for x in (16, 304)]
    shape = dict(width=320, height=180, test_grid=False, slices=[dict(columns=2, rows=2, points=corners, turns=0, flip_x=False, flip_y=False)])
    show["display_outputs"] = [dict(slot=1, config=dict(display={"Id": {"id": "left"}}, source="Program")),
                               dict(slot=2, config=dict(display={"Id": {"id": "right"}}, source="Program", projection=shape))]
    with open(root + "/project.json", "w") as f: json.dump(doc, f)
    with open(WORK + "/screens.tsv", "w") as f: f.write("id=left\tmode=320x180@60\nid=right\tmode=320x180@60\tx=320\n")
    env.update(LD_PRELOAD=SHIM, SLOW_ROOT=root, SLOW_SEE=WORK, SLOW_GATE=WORK + "/gate", SLOW_LOG=WORK + "/calls", SLOW_EVEN="0")
    log = open(WORK + "/log", "w")
    p = subprocess.Popen([DAEMON, "serve", root, "--port", str(port), "--native-media", "--diagnostic-display-inventory", WORK + "/screens.tsv"],
                         stdin=subprocess.DEVNULL, stdout=log, stderr=log, env=env)
    try:
        until = time.monotonic() + 30
        while True:
            try:
                now = painted(port)
                if now and min(now[1].values()) > 0: break
            except (OSError, ValueError, KeyError): pass
            if time.monotonic() > until or p.poll() is not None:
                raise SystemExit("FAIL the windows are not live: " + open(WORK + "/log").read()[-800:])
            time.sleep(0.1)
        presses = Presses(port); presses.start()
        time.sleep(1)
        healthy, _ = share(port, 4)
        print("healthy disk: %.0f %% of the pictures in the plain window, %.0f %% in the projected one" % (healthy[1] * 100, healthy[2] * 100))
        stalls, waited = [], []
        for _ in range(ROUNDS):
            begin = time.monotonic()
            if not NOSTALL:
                gate[8:16] = struct.pack("=Q", 1)
                gate[0:8] = struct.pack("=Q", int((begin + STALL) * 1e9))
            time.sleep(0.2)
            seen, end = share(port, 1.3)
            if end > begin + STALL and not NOSTALL: print("   the count of this stall ended %.0f ms after it" % ((end - begin - STALL) * 1000))
            mine = [took for sent, took in list(presses.took) if begin <= sent and sent + took <= begin + STALL and took >= 0.08]
            waited += mine
            stalls.append(seen)
            print("stall: %.0f %% plain, %.0f %% projected; %d presses waited, the longest %.0f ms" %
                  (seen[1] * 100, seen[2] * 100, len(mine), max(mine, default=0) * 1000))
            time.sleep(max(0, begin + STALL + 1.5 - time.monotonic()))
        presses.on = False
        if presses.odd: raise SystemExit("FAIL a press got no answer: " + presses.odd)
        p.terminate()
        if p.wait(30): raise SystemExit("FAIL the daemon ended with %s" % p.returncode)
    finally:
        if p.poll() is None: p.kill(); p.wait()
    bad = 0
    for slot, name in ((1, "plain"), (2, "projected")):
        least = min(s[slot] for s in stalls)
        if least < 0.8 * healthy[slot]:
            print("FAIL the %s window painted %.0f %% of its pictures in a stall, and %.0f %% before" % (name, least * 100, healthy[slot] * 100)); bad = 1
    if bad: return 1
    if min(healthy.values()) < 0.95:
        print("NO VERDICT: without a stall a window painted only %.0f %% of its pictures: this machine is too slow now" % (min(healthy.values()) * 100)); return 75
    if len(waited) < 5:
        print("NO VERDICT: only %d presses had to wait for the disk" % len(waited)); return 75
    return 0


sys.exit(main())
