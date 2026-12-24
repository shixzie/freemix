"""Who may do what at the ports of a real daemon: requests, origins, roles, limits and secrets.

usage: hostile_access.py        (FM_BIN, FM_WORK)
Cases marked "today" assert what the daemon does now and name the finding; a fix changes them.
"""
import http.client, json, os, re, secrets, signal, socket, ssl, subprocess, sys, threading, time, urllib.parse
import hostile_ports as ports
import hostile_wire as wire

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
bad = []


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok and not str(seen).startswith("today") else ": %s" % str(seen)[:400]), flush=True)
    if not ok: bad.append(name)


show = ports.Show()
WEB, HOST = show.port["web"], "127.0.0.1:%d" % show.port["web"]
loose = ssl.create_default_context()
loose.check_hostname, loose.verify_mode = False, ssl.CERT_NONE


def raw(data, where="127.0.9.1", wait=3):
    """Everything the web port answers to these bytes."""
    s = loose.wrap_socket(socket.create_connection(("127.0.0.1", WEB), timeout=wait, source_address=(where, 0)), server_hostname="mixer.local")
    try:
        s.sendall(data)
        out = b""
        while True:
            part = s.recv(65536)
            if not part: return out
            out += part
    except (OSError, ssl.SSLError):
        return out
    finally:
        s.close()


serial = [0]


def ask(method, path, body=None, headers=None, where=None):
    serial[0] += 1
    where = where or "127.0.10.%d" % (serial[0] % 200 + 1)
    c = http.client.HTTPSConnection("127.0.0.1", WEB, timeout=10, context=loose, source_address=(where, 0))
    try:
        c.request(method, path, body, dict({"Host": HOST}, **(headers or {})))
        r = c.getresponse()
        return r.status, r.read(), r.headers
    finally:
        c.close()


def codes(answer): return [int(x) for x in re.findall(rb"HTTP/1\.1 (\d\d\d)", answer)]


bearer = lambda role: {"Authorization": "Bearer " + show.keys[role]}
FORM = {"Content-Type": "application/x-www-form-urlencoded", "Origin": "https://" + HOST}

# ---------------------------------------------------------------- two readings of one request
inner = "GET /api/status HTTP/1.1\r\nHost: %s\r\nAuthorization: Bearer %s\r\n\r\n" % (HOST, show.keys["VIEWER"])
for name, more in (("two lengths", "Content-Length: 0\r\nContent-Length: %d\r\n" % len(inner)), ("length and coding", "Content-Length: %d\r\nTransfer-Encoding: chunked\r\n" % len(inner)),
                   ("coding twice", "Transfer-Encoding: chunked\r\nTransfer-Encoding: identity\r\n"), ("coding misspelt", "Transfer-Encoding: xchunked\r\n"), ("signed length", "Content-Length: +5\r\n"),
                   ("space before the colon", "Content-Length : 5\r\n"), ("folded line", "X: a\r\n Content-Length: 5\r\n"), ("bare line feed", "X: a\nContent-Length: 5\r\n"), ("header name in another script", "X-Café: 1\r\n")):
    got = raw(("POST /login HTTP/1.1\r\nHost: %s\r\n%s\r\n%s" % (HOST, more, inner)).encode())
    check("smuggling: %s is refused and the rest is not run" % name, 200 not in codes(got) and len(codes(got)) <= 1, codes(got))
got = raw(("GET /api/status HTTP/1.1\r\nHost: %s\r\nHost: evil.example\r\nAuthorization: Bearer %s\r\n\r\n" % (HOST, show.keys["VIEWER"])).encode())
check("two Host headers are refused", 200 not in codes(got), codes(got))
got = ask("GET", "/api/status", None, dict(bearer("VIEWER"), Host="evil.example"))
check("a foreign Host is refused (DNS changes)", got[0] not in (200,), got[0])

# ---------------------------------------------------------------- paths
passwd = open("/etc/passwd", "rb").read(40)
wrong = []
for path in ("/../../../../etc/passwd", "/%2e%2e/%2e%2e/%2e%2e/etc/passwd", "/..%2f..%2f..%2fetc/passwd", "//etc/passwd", "/v1/assets/image?name=../../../../etc/passwd", "/v1/assets/image?name=%2Fetc%2Fpasswd",
             "/api/monitor/replay/..%2F..%2Fproject.json", "/api/monitor/replay/%00", "/tally/%00", "/v1/data/..%2f..%2fetc%2fpasswd", "/locales/..%2f..%2fetc%2fpasswd", "/%c0%ae%c0%ae/", "/\\..\\..\\etc\\passwd", "/api/status%00.html"):
    for role in ("OPERATOR", "ADMIN"):
        status, body, _ = ask("GET", path, None, bearer(role))
        if passwd in body or b'"project"' in body or (status == 200 and "passwd" in path) or status >= 500 and status != 503: wrong.append((path, role, status, body[:80]))
check("no path leaves its folder", not wrong, wrong)
os.symlink("/etc", show.bundle + "/assets/out") if os.path.isdir(show.bundle + "/assets") else None

# ---------------------------------------------------------------- origins and cookies
status, page, headers = ask("GET", "/operator")
jar = "; ".join(v.split(";")[0] for k, v in headers.items() if k.lower() == "set-cookie")
challenge = (re.findall(rb"name='csrf' value='([^']+)'", page) + [b""])[0].decode()
form = urllib.parse.urlencode({"token": show.keys["OPERATOR"], "csrf": challenge, "page": "/operator"})
check("sign-in from another site is refused", ask("POST", "/login", form, dict(FORM, Cookie=jar, Origin="https://evil.example"))[0] == 403)
check("sign-in without an origin is refused", ask("POST", "/login", form, {"Content-Type": FORM["Content-Type"], "Cookie": jar})[0] == 403)
check("sign-in with a wrong challenge is refused", ask("POST", "/login", form.replace(challenge, "0" * 32), dict(FORM, Cookie=jar))[0] in (400, 401, 403))
status, _, headers = ask("POST", "/login", form, dict(FORM, Cookie=jar))
cookies = [v for k, v in headers.items() if k.lower() == "set-cookie"]
signed = "; ".join(v.split(";")[0] for v in cookies if "Max-Age=0" not in v)
check("sign-in with everything right works", status in (302, 303) and signed, (status, len(cookies)))
check("the session cookie is Secure, HttpOnly and SameSite", bool(cookies) and all("Secure" in c and "HttpOnly" in c and "SameSite" in c for c in cookies), [re.sub("=[^;]*", "=...", c, count=1) for c in cookies])
before = show.status()
wrong = []
for path in ("/action", "/titles/action", "/mixer/action", "/logout"):
    for name, more in (("foreign origin", {"Origin": "https://evil.example"}), ("cross-site", {"Sec-Fetch-Site": "cross-site"}), ("same machine, other port", {"Origin": "https://127.0.0.1:1"}), ("null origin", {"Origin": "null"}), ("no token", {})):
        got = ask("POST", path, "op=cut&revision=0&csrf=", dict(FORM, Cookie=signed, **more))[0]
        if got not in (403, 404): wrong.append((path, name, got))
for path, body in (("/api/switch/cut", {}), ("/api/record/stop", {}), ("/api/stream/stop", {}), ("/api/switch/preview", {"input": 2}), ("/api/media/control", {"input": 1, "operation": "play"}), ("/api/overlays", {"channel": 1})):
    got = ask("POST", path, json.dumps(body), {"Content-Type": "application/json", "Cookie": signed})[0]
    if got not in (401, 403, 404, 405): wrong.append((path, "cookie instead of a token", got))
check("a page elsewhere cannot act with the browser's cookie", not wrong, wrong)
now = show.status()
check("and nothing changed", all(now[k] == before[k] for k in ("revision", "desired_program", "recording_active")), (before["revision"], now["revision"]))

# ---------------------------------------------------------------- roles over HTTP and the whole agent catalogue
wrong = []
for path, body in (("/api/switch/cut", {}), ("/api/switch/preview", {"input": 2}), ("/api/switch/transition", {"kind": "fade", "frames": 10}), ("/api/record/stop", {}), ("/api/record/start", {}), ("/api/stream/start", {"target": 1}),
                   ("/api/stream/stop", {"target": 1}), ("/api/media/control", {"input": 1, "operation": "play"}), ("/api/media/settings", {"input": 1, "speed_basis_points": 5000}), ("/api/overlays", {"channel": 1, "source": 2}), ("/v1/social/action", {})):
    for who, headers in (("nobody", {}), ("viewer", bearer("VIEWER")), ("wrong", {"Authorization": "Bearer " + "0" * 64})):
        got = ask("POST", path, json.dumps(body), dict(headers, **{"Content-Type": "application/json"}))[0]
        if got not in (401, 403, 404, 405): wrong.append((path, who, got))
check("no viewer and no stranger acts over HTTP", not wrong, wrong)


def cli(words, role, wait=30):
    env = {"PATH": os.environ["PATH"], "HOME": WORK, "FREEMIX_CONTROL_TOKEN": show.keys[role]}
    run = subprocess.run([BIN + "/freemix-cli"] + words, env=env, capture_output=True, text=True, timeout=wait, stdin=subprocess.DEVNULL)
    text = run.stdout if run.returncode == 0 else run.stderr or run.stdout
    try: return run.returncode, json.loads(text)
    except ValueError: return run.returncode, {"text": text[-300:]}


CONTROL = ["--control", "127.0.0.1:%d" % show.port["control"]]
methods, at = [], 0
while True:
    _, got = cli(["agent", "search", "--all", "--limit", "20", "--offset", str(at)], "VIEWER")
    rows = got.get("items", [])
    methods += rows
    at += len(rows)
    if not rows or at >= got.get("total", 0): break
_, seen = cli(["agent", "call", "show.get", "{}"] + CONTROL, "OPERATOR")


def sample(name, rule):
    kind = rule.get("type")
    if name in ("project", "log", "revision"): return seen.get(name, "1")
    if name == "retryKey": return "role-" + secrets.token_hex(6)
    if "const" in rule: return rule["const"]
    if rule.get("enum"): return rule["enum"][0]
    for some in ("anyOf", "oneOf"):
        if rule.get(some): return sample(name, rule[some][0])
    if isinstance(kind, list): kind = kind[0]
    if kind == "integer" or kind == "number": return rule.get("minimum", 1)
    if kind == "boolean": return True
    if kind == "array": return [sample("", rule.get("items", {"type": "string"}))] * max(1, rule.get("minItems", 1))
    if kind == "object": return {k: sample(k, v) for k, v in rule.get("properties", {}).items() if k in rule.get("required", [])}
    return "1"


grants = {}
answers, ran = {}, []
writes = [m for m in methods if m.get("write") and m.get("role") != "viewer"]
if not writes: print("  search answered: %s" % json.dumps(got)[:300])


why = {}


def try_one(m, tries=20):
    schema = m["inputSchema"]
    example = (schema.get("examples") or [None])[0]
    args = {k: sample(k, v) for k, v in schema.get("properties", {}).items() if k in schema.get("required", [])}
    if isinstance(example, dict): args = dict(example, **{k: v for k, v in args.items() if k in ("project", "log", "revision", "retryKey") or k not in example})
    code, got = cli(["agent", "call", m["method"], json.dumps(args)] + CONTROL + ["--project", str(seen.get("project")), "--grant", "graphics-read,switch,edit,media,audio,plugins,clocks,automation,record,stream,replay,history,station"], "VIEWER")
    if got.get("code") == "connection_failed" and tries:
        why[json.dumps(got.get("message"))[:200]] = why.get(json.dumps(got.get("message"))[:200], 0) + 1
        time.sleep(0.3)
        return try_one(m, tries - 1)
    word = got.get("code") or got.get("error") or ("accepted" if code == 0 else got.get("text", "?")[:60])
    answers.setdefault(str(word), []).append(m["method"])
    if code == 0: ran.append((m["method"], json.dumps(got)[:120]))


queue = list(writes)
def worker():
    while queue:
        try: m = queue.pop()
        except IndexError: return
        try: try_one(m)
        except Exception as error: answers.setdefault("script %r" % error, []).append(m["method"])
crew = [threading.Thread(target=worker) for _ in range(int(os.environ.get('CREW', '2')))]
for t in crew: t.start()
for t in crew: t.join()
print("  %d methods, %d writes; a viewer was answered: %s" % (len(methods), len(writes), {k: len(v) for k, v in answers.items()}))
print("  connections that failed and were tried again: %s" % why)
print("  refused before the server: %s" % {k: v[:4] for k, v in answers.items()})
check("a viewer runs none of the writing methods", len(writes) > 50 and not ran, ran[:6] or len(writes))
check("and the project did not change", show.status()["revision"] == now["revision"], (now["revision"], show.status()["revision"]))

# ---------------------------------------------------------------- the same without the CLI's own check
ONE = 1
wrong = {}
for payload in ("Cut", {"SelectPreview": {"input": 2}}, {"Fade": {"duration_frames": 5}}, {"RecordStop": {"recorder": 1}}, {"StreamStart": {"target": 1}}, {"SetOverlay": {"channel": 1, "source": ONE, "active": True, "duration_frames": 1}},
                {"RemoveInput": {"input": ONE}}, {"RenameInput": {"input": ONE, "name": "x"}}, {"ReorderInputs": {"inputs": [2, 1, 3, 4]}}, {"Media": {"input": ONE, "operation": "Play"}}, {"RunScript": {"script": 1}}, {"Undo": {"expected_edit": 1}},
                {"SetFadeToBlack": {"active": True, "duration_frames": 0}}, {"ListEdit": {"operation": {"input": 1, "operation": {"ImportM3u": {"text": "#EXTM3U\na.mp4\n", "folder": "", "index": None}}}}}):
    name = payload if isinstance(payload, str) else next(iter(payload))
    try:
        c = wire.Control(show.port["control"], show.keys["VIEWER"], role="Admin")
        if c.hello[1].get("granted_role") not in ("Viewer", None): wrong[name] = c.hello
        said = json.dumps(c.command(payload, revision=now["revision"], wait=4))
        c.close()
    except (wire.Gone, TimeoutError) as error: said = repr(error)
    wrong[name] = "permission_denied" in said or "PermissionDenied" in said or said[:230]
check("the server refuses a viewer's raw commands, whatever role it asks for", all(v is True for v in wrong.values()), {k: v for k, v in wrong.items() if v is not True})
check("and nothing changed", show.status()["revision"] == now["revision"])

# ---------------------------------------------------------------- one key, two commands
heard = []
try:
    c = wire.Control(show.port["control"], show.keys["OPERATOR"], role="Operator")
    for n in (4, 3, 4):
        heard.append(c.command({"SelectPreview": {"input": n}}, key="same-key", revision=show.status()["revision"], wait=4))
except (wire.Gone, TimeoutError) as error:
    heard.append((repr(error), [(k, json.dumps(b)[:150]) for k, b in c.told(1) if k != "AudioMeters"]))
seen = show.status()
check("a retry key cannot run another command", len(heard) == 3 and "Accepted" in json.dumps(heard[0]) and "Accepted" not in json.dumps(heard[1]) and seen["desired_preview"] == 4, (heard, seen.get("desired_preview")))

# ---------------------------------------------------------------- limits: today's behaviour, by finding
pair = lambda where: ask("POST", "/v1/pair", "code=000000&name=x", dict(FORM), where)[0]
tries = [pair("127.0.20.1") for _ in range(6)]
other = pair("127.0.21.1")
check("guessing codes is stopped at the sixth try", tries[5] == 429 and 429 not in tries[:5], tries)
# M1: clients cannot be told apart, so one guesser also stops everybody else for a minute.
check("M1 one guesser blocks pairing for other addresses", other == 429, "today %s" % other)

held = []
for host in ("127.0.30.1", "127.0.30.2"):
    for _ in range(64):
        try: held.append(loose.wrap_socket(socket.create_connection(("127.0.0.1", WEB), timeout=3, source_address=(host, 0)), server_hostname="mixer.local"))
        except (OSError, ssl.SSLError): break
time.sleep(1)
def reach(where):
    try: return ask("GET", "/api/status", None, bearer("VIEWER"), where)[0]
    except (OSError, http.client.HTTPException) as error: return type(error).__name__
began, away = time.monotonic(), reach("127.0.31.1")
frames = show.status()["frame"]
time.sleep(2)
moving = show.status()["frame"] - frames
while away != 200 and time.monotonic() - began < 90:
    time.sleep(1)
    away = reach("127.0.31.1")
back = time.monotonic() - began
# M2: silent connections from a few addresses hold every place.
check("M2 silent connections keep newcomers out for a while, then end", away == 200 and moving > 40, "today a newcomer waits %.0f s behind %d silent connections; the show moved %d frames in 2 s" % (back, len(held), moving))
for s in held: s.close()

# ---------------------------------------------------------------- secrets
bundle = WORK + "/support.zip"
code, got = cli(["support-bundle", bundle] + CONTROL, "ADMIN")
places = {"log": show.text().encode(), "ps": subprocess.run(["ps", "axww", "-o", "args"], capture_output=True).stdout}
if code == 0:
    import zipfile
    z = zipfile.ZipFile(bundle)
    places["support bundle"] = b"".join(z.read(n) for n in z.namelist())
for root, _, files in os.walk(show.bundle):
    for f in files:
        p = os.path.join(root, f)
        if not os.path.islink(p): places["project " + f] = open(p, "rb").read()
leaks = [(where, role) for where, text in places.items() for role, key in show.keys.items() if key.encode() in text]
check("no token is in the log, the process list, the project or the support bundle", code == 0 and not leaks, leaks or (code, got))
show.child.send_signal(signal.SIGTERM)
check("the daemon stops cleanly", show.child.wait(60) == 0, show.child.returncode)
print("FAIL " + ", ".join(bad) if bad else "PASS hostile access")
sys.exit(1 if bad else 0)
