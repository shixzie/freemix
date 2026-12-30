"""Who may do what at the ports of a real daemon: requests, origins, roles, limits and secrets.

usage: hostile_access.py        (FM_BIN, FM_WORK)
"""
import base64, http.client, json, os, re, secrets, signal, socket, ssl, subprocess, sys, threading, time, urllib.parse
import hostile_ports as ports
import hostile_wire as wire

BIN, WORK = os.environ["FM_BIN"], os.environ["FM_WORK"]
bad = []


def check(name, ok, seen=""):
    print("%s %s%s" % ("PASS" if ok else "FAIL", name, "" if ok and not str(seen).startswith("today") else ": %s" % str(seen)[:400]), flush=True)
    if not ok: bad.append(name)


# Data feeds and the social desk take signed pushes, one source each. Their doors read larger bodies than any other.
pushed, desk = WORK + "/feeds.json", WORK + "/social.json"
for path, what in ((pushed, {"version": 1, "sources": [{"id": "live", "push": {"token_env": "FREEMIXD_FEED_LIVE"}, "format": "csv"}],
                             "titles": [{"id": "t", "source": "live", "input": 2, "row": 0, "fields": [{"field": 1, "column": "name", "kind": "text"}]}]}),
                   (desk, {"version": 1, "sources": [{"id": "hook", "zoom": {}, "secret_env": "FREEMIXD_SOCIAL_ZOOM"}]})):
    with open(os.open(path, os.O_CREAT | os.O_WRONLY, 0o600), "w") as f: json.dump(what, f)
show = ports.Show(["--data-feeds", pushed, "--social", desk], {"FREEMIXD_FEED_LIVE": secrets.token_hex(32), "FREEMIXD_SOCIAL_ZOOM": secrets.token_hex(32)})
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
                   ("/api/stream/stop", {"target": 1}), ("/api/media/control", {"input": 1, "operation": "play"}), ("/api/media/settings", {"input": 1, "speed_basis_points": 5000}), ("/api/overlays", {"channel": 1, "source": 2}), ("/v1/social/action", {"op": "clear"})):
    for who, headers in (("nobody", {}), ("viewer", bearer("VIEWER")), ("wrong", {"Authorization": "Bearer " + "0" * 64})):
        got = ask("POST", path, json.dumps(body), dict(headers, **{"Content-Type": "application/json"}))[0]
        if got not in (401, 403, 404, 405): wrong.append((path, who, got))
check("no viewer and no stranger acts over HTTP", not wrong, wrong)

# ---------------------------------------------------------------- the version, and how many commands a client may send
got = ask("GET", "/api/version")
check("a stranger reads the number of the HTTP interface and nothing else", got[0] == 200 and json.loads(got[1]) == {"api": 1}, got[:2])
got = ask("GET", "/api/version", None, bearer("VIEWER"))
check("a viewer also reads the release, the protocol and the project format", got[0] == 200 and set(json.loads(got[1])) == {"api", "release", "protocol", "project_format", "vmix"}, got[:2])


def press(link, target, method="GET"):
    link.request(method, target, "{}" if method == "POST" else None, dict(bearer("OPERATOR"), Host=HOST, **{"Content-Type": "application/json"}))
    r = link.getresponse()
    return r.status, r.read(), r.headers


# On one connection: a function that nobody knows is a command too, and changes nothing. First as a T-bar sends, then as fast as it goes.
link = http.client.HTTPSConnection("127.0.0.1", WEB, timeout=10, context=loose, source_address=("127.0.11.1", 0))
calm, begin = [], time.monotonic()
for n in range(300):
    time.sleep(max(0, begin + n / 60 - time.monotonic()))
    calm.append(press(link, "/api?Function=Nope")[0])
check("60 commands a second are all taken", set(calm) == {500}, sorted(set(calm)))
begin, tries, over = time.monotonic(), 0, None
while over is None and tries < 5000:
    tries += 1
    got = press(link, "/api?Function=Nope")
    if got[0] == 429: over = got
took = time.monotonic() - begin
check("a flood of commands gets 429, a wait and the reason", over and over[2]["Retry-After"] == "1" and b"too many commands" in over[1], (tries, round(took, 1), over and over[:2]))
check("and not before 300", tries > 300, tries)
stops = []
for n in range(20):
    press(link, "/api?Function=Nope")
    stops.append(press(link, "/api/stream/stop", "POST")[0])
check("a stop passes while other commands are over the limit", over and 429 not in stops, stops)
check("the same token at another address goes on", ask("GET", "/api?Function=Nope", None, bearer("OPERATOR"), "127.0.11.2")[0] == 500)
link.close()


def cli(words, role, wait=30):
    env = {"PATH": os.environ["PATH"], "HOME": WORK, "FREEMIX_CONTROL_TOKEN": show.keys[role]}
    run = subprocess.run([BIN + "/freemix-cli"] + words, env=env, capture_output=True, text=True, timeout=wait, stdin=subprocess.DEVNULL)
    text = run.stdout if run.returncode == 0 else run.stderr or run.stdout
    try: return run.returncode, json.loads(text)
    except ValueError: return run.returncode, {"text": text[-300:]}


CONTROL = ["--control", "127.0.0.1:%d" % show.port["control"]]
methods, at = [], 0
while True:
    _, got = cli(["agent", "search", "--all", "--schema", "--limit", "20", "--offset", str(at)], "VIEWER")
    methods += [dict(row["schema"], method=row["path"], inputSchema=row["schema"]["input"]) for row in got.get("items", [])]
    if not got.get("next"): break
    at = got["next"]["offset"]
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
    code, got = cli(["agent", "call", m["method"], json.dumps(args)] + CONTROL + ["--project", str(seen.get("project")), "--grant", "graphics-read,switch,edit,media,audio,plugins,clocks,automation,record,stream,replay,history,station,pairing,calls"], "VIEWER")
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
wrong, early = {}, 0
for payload in ("Cut", {"SelectPreview": {"input": 2}}, {"Fade": {"duration_frames": 5}}, {"RecordStop": {"recorder": 1}}, {"StreamStart": {"target": 1}}, {"SetOverlay": {"channel": 1, "source": ONE, "active": True, "duration_frames": 1}},
                {"RemoveInput": {"input": ONE}}, {"RenameInput": {"input": ONE, "name": "x"}}, {"ReorderInputs": {"inputs": [2, 1, 3, 4]}}, {"Media": {"input": ONE, "operation": "Play"}}, {"RunScript": {"script": 1}}, {"Undo": {"expected_edit": 1}},
                {"SetFadeToBlack": {"active": True, "duration_frames": 0}}, {"ListEdit": {"operation": {"input": 1, "operation": {"ImportM3u": {"text": "#EXTM3U\na.mp4\n", "folder": "", "index": None}}}}}):
    name = payload if isinstance(payload, str) else next(iter(payload))
    try:
        c = wire.Control(show.port["control"], show.keys["VIEWER"], role="Admin")
        for _ in range(20):  # the calls before this one may have used up the allowance; the answer says so
            if "session_limit" not in json.dumps(c.hello): break
            early += 1
            time.sleep(0.2)
            c = wire.Control(show.port["control"], show.keys["VIEWER"], role="Admin")
        if c.hello[1].get("granted_role") not in ("Viewer", None): wrong[name] = c.hello
        said = json.dumps(c.command(payload, revision=now["revision"], wait=4))
        c.close()
    except (wire.Gone, TimeoutError) as error: said = repr(error)
    wrong[name] = "permission_denied" in said or "PermissionDenied" in said or said[:230]
print("  told to come again: %d times" % early)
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

# ---------------------------------------------------------------- pairing while others guess
desk = wire.Control(show.port["control"], show.keys["ADMIN"], role="Admin", timeout=20)


def offered(role="Viewer"):
    """What the operator's desk shows after offering a pairing: the short code and the link's."""
    desk.count += 1
    desk.raw(json.dumps({"Client": {"0": {"WebAccessRequest": {"0": {"request_id": "p%d" % desk.count, "action": {"Pair": {"role": role}}}}}}}).encode() + b"\n")
    end = time.monotonic() + 10
    while True:
        kind, body = desk.answer(max(0.01, end - time.monotonic()))
        if kind in ("WebAccess", "Error", "Other"):
            found = ports_deep(body, "pairing")
            if not found: raise SystemExit("FAIL no pairing offered: %s %s" % (kind, json.dumps(body)[:300]))
            return found["code"], found["link_code"]


def ports_deep(value, name):
    if isinstance(value, dict) and value.get(name): return value[name]
    rows = value.values() if isinstance(value, dict) else value if isinstance(value, list) else []
    return next((got for got in (ports_deep(r, name) for r in rows) if got), None)


def pair(code, where):
    status, body, _ = ask("POST", "/v1/pair", urllib.parse.urlencode({"code": code, "name": "x"}), FORM, where)
    try: return status, json.loads(body)
    except ValueError: return status, {}


code, link = offered()
wrong = "000001" if code == "000000" else "000000"
tries = [pair(wrong, "127.0.20.1") for _ in range(6)]
check("guessing codes is stopped at the sixth try, by the address's own limit", tries[5][0] == 429 and all(t[0] != 429 for t in tries[:5]) and tries[5][1].get("limit") == "address", [(s, b.get("error"), b.get("limit")) for s, b in tries])
status = pair(code, "127.0.21.1")[0]
check("one guesser neither blocks nor ends the pairing for another address", status == 200, status)
code, link = offered("Operator")
wrong = "000001" if code == "000000" else "000000"
crowd = [pair(wrong, "127.0.22.%d" % (n + 1)) for n in range(130)]
stopped = [b.get("limit") for s, b in crowd if s == 429]
check("guessers with many addresses meet the limit for everyone", 20 < len(stopped) < 130 and set(stopped) == {"everyone"}, (len(stopped), set(stopped)))
code, link = offered("Operator")
status = pair(link, "127.0.23.1")[0]
check("the desk offers a pairing and its link works all the same", status == 200, status)
desk.close()

# ---------------------------------------------------------------- guessing access tokens, and bodies of strangers
def door(token, where):
    """The WebSocket door takes the token among its protocols."""
    got = raw(("GET /v1/control HTTP/1.1\r\nHost: %s\r\nOrigin: https://%s\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Version: 13\r\n"
               "Sec-WebSocket-Key: MDEyMzQ1Njc4OWFiY2RlZg==\r\nSec-WebSocket-Protocol: freemix.control.v1, freemix.bearer.%s\r\n\r\n" % (HOST, HOST, base64.urlsafe_b64encode(token.encode()).decode().rstrip("="))).encode(), where, 1)
    return (codes(got) or [0])[0]


def form_in(token, where):
    s, page, head = ask("GET", "/operator", where=where)
    jar = "; ".join(v.split(";")[0] for k, v in head.items() if k.lower() == "set-cookie")
    word = re.search(rb"name='csrf' value='([^']+)'", page).group(1).decode()
    return ask("POST", "/login", urllib.parse.urlencode({"csrf": word, "token": token}), dict(FORM, Cookie=jar), where)[0]


ways = {"a bearer": lambda t, w: ask("GET", "/api/status", headers={"Authorization": "Bearer " + t}, where=w)[0], "the sign-in form": form_in, "the WebSocket door": door}
for n, (name, go) in enumerate(ways.items()):
    where, good = "127.0.30.%d" % (n + 1), show.keys["VIEWER"]
    seen = [go("%040d" % (1000 * n + k), where) for k in range(8)]
    check("guessing tokens with %s is stopped at the sixth" % name, seen == [401] * 5 + [429] * 3, seen)
    right = go(good, where)
    check("a right guess with %s is not told then" % name, right == 429, right)
    away = go(good, "127.0.31.%d" % (n + 1))
    check("%s still works from another address" % name, away in (101, 200, 302, 303), away)
where = "127.0.32.1"
first = ways["a bearer"](show.keys["OPERATOR"], where)
stale = [ways["a bearer"]("9" * 40, where) for _ in range(30)]
for k in range(6): ways["a bearer"]("%041d" % k, where)
check("a stale token asked again and again is one guess, and who already works there goes on", first == 200 and set(stale) == {401} and ways["a bearer"](show.keys["OPERATOR"], where) == 200, (first, stale))


def unread(path, extra=b"", size=900000, method="POST"):
    """The first answer to a request whose body never comes. Without a size it is announced in chunks."""
    length = b"Transfer-Encoding: chunked" if size is None else b"Content-Length: %d" % size
    return (codes(raw(b"%s %s HTTP/1.1\r\nHost: %s\r\nContent-Type: application/json\r\n%s%s\r\n\r\n" % (method.encode(), path.encode(), HOST.encode(), extra, length), "127.0.33.1", 2)) or [0])[0]


paths = ["/api/switch/cut", "/api/overlays", "/login", "/logout", "/action", "/titles/action", "/mixer/action", "/titles/preview", "/v1/pair", "/v1/data/x", "/v1/telestrator", "/draw/ink", "/no-such-path"]
seen = {p: unread(p) for p in paths}
check("a stranger's large body is refused by its header on every path", all(s in (401, 403, 404, 413) for s in seen.values()), seen)
# Just below the limit of each route, where no length refuses it. No answer (0) means that the daemon waits for the body.
within = {"/titles/action": 90000, "/titles/preview": 90000, "/desk/do": 8000, "/draw/ink": 8000, "/v1/data/x": 200000, "/v1/social/zoom/x": 60000}
for name, extra in (("no cookie", b""), ("made-up cookies", b"Cookie: __Host-freemix=" + b"a" * 64 + b"; __Host-freemix-device=fmd1_" + b"b" * 43 + b"\r\n")):
    seen = {p: unread(p, extra, size) for p, size in within.items()}
    check("a stranger's body within a route's limit is refused by its header, with " + name, all(s in (401, 403, 404) for s in seen.values()), seen)
# Headers that anybody can make up open the route of a push, up to its own limit, and nothing beside it.
now = time.time()
for door, name, size, made_up in (("/v1/data/", "live", 200000, b"X-FreeMix-Timestamp: %d\r\nX-FreeMix-Signature: %s\r\n" % (now * 1000, b"0" * 64)),
                                  ("/v1/social/zoom/", "hook", 60000, b"x-zm-request-timestamp: %d\r\nx-zm-signature: v0=%s\r\n" % (now, b"0" * 64))):
    beside = {(method, path, n or "chunks"): unread(path, made_up, n, method) for method, path in (("PUT", door + name), ("POST", door + name + "/x"), ("POST", door)) for n in (size, None)}
    check("made-up push headers at %s open no body for another method or path" % door, all(s in (401, 403, 404, 405, 413) for s in beside.values()), beside)
    check("the same headers at the route of %s are read, so the check above is one" % door, unread(door + name, made_up, size) == 0)

# ---------------------------------------------------------------- places at the web port


def silent(hosts, each, after=b""):
    """Connections that finish the handshake, say `after` and then nothing."""
    out = []
    for host in hosts:
        for _ in range(each):
            try:
                s = loose.wrap_socket(socket.create_connection(("127.0.0.1", WEB), timeout=3, source_address=(host, 0)), server_hostname="mixer.local")
                if after:
                    s.sendall(after)
                    s.recv(4096)
                out.append(s)
            except (OSError, ssl.SSLError): break
    return out


def reach(where):
    try: return ask("GET", "/api/status", None, bearer("VIEWER"), where)[0]
    except (OSError, http.client.HTTPException) as error: return type(error).__name__


def frame_now():
    """Again on a new connection: a long wait may have ended the one that was open."""
    for _ in range(5):
        try: return show.status()["frame"]
        except (OSError, http.client.HTTPException): time.sleep(0.5)
    return -1


asked = ("GET /health HTTP/1.1\r\nHost: %s\r\n\r\n" % HOST).encode()
for name, hosts, each, after, rest, limit in (("silent connections of two addresses", ["127.0.30.%d" % n for n in (1, 2)], 64, b"", 0, 3), ("silent connections of twelve addresses", ["127.0.32.%d" % n for n in range(1, 13)], 16, b"", 0, 3),
                                              ("idle connections of two addresses that were answered once", ["127.0.34.%d" % n for n in (1, 2)], 64, asked, 6, 3)):
    held = silent(hosts, each, after)
    time.sleep(rest)
    began, frames, away = time.monotonic(), frame_now(), None
    while away != 200 and time.monotonic() - began < 90:
        away = reach("127.0.31.%d" % (len(name) % 200 + 1))
        if away != 200: time.sleep(0.5)
    took = time.monotonic() - began
    time.sleep(1)
    rate = (frame_now() - frames) / (time.monotonic() - began)
    check("%s do not keep a newcomer out" % name, away == 200 and took < limit and rate > 24, "waited %.1f s behind %d; %.1f frames/s" % (took, len(held), rate))
    for s in held: s.close()
    time.sleep(1)
s = socket.create_connection(("127.0.0.1", WEB), timeout=30, source_address=("127.0.36.1", 0))
began = time.monotonic()
try: s.recv(1)
except OSError: pass
took = time.monotonic() - began
s.close()
check("a handshake that never comes ends within a few seconds", took < 7, "%.1f s" % took)

# ---------------------------------------------------------------- places at the control port


class Crowd:
    """Keeps `size` connections to a port that say `words` and nothing else, and opens each again as soon as it is closed."""
    def __init__(self, port, size, words=b""):
        self.port, self.words, self.over, self.heard, self.closed = port, words, False, b"", 0
        self.all = [self.fresh() for _ in range(size)]
        self.thread = threading.Thread(target=self.run, daemon=True)
        self.thread.start()

    def fresh(self):
        s = socket.socket()
        s.setblocking(False)
        s.connect_ex(("127.0.0.1", self.port))
        return [s, False]

    def run(self):
        while not self.over:
            for i, (s, said) in enumerate(self.all):
                try:
                    if self.words and not said:
                        s.send(self.words)
                        self.all[i][1] = True
                    part = s.recv(4096)
                    self.heard += part[:200]
                    if part: continue
                except BlockingIOError: continue
                except OSError as error:
                    if error.errno in (11, 107, 115): continue  # not connected yet
                s.close()
                self.closed += 1
                self.all[i] = self.fresh()
            time.sleep(0.005)

    def end(self):
        self.over = True
        self.thread.join()
        for s, _ in self.all: s.close()


DOOR = show.port["control"]
for name, words in (("silent", b""), ("half a token", b"Bearer abc"), ("a wrong token", b"Bearer " + b"x" * 40 + b"\n")):
    crowd = Crowd(DOOR, 200, words)
    time.sleep(3)
    began, frames, waits, failed = time.monotonic(), frame_now(), [], []
    for _ in range(5):
        start = time.monotonic()
        try:
            studio = wire.Control(DOOR, show.keys["OPERATOR"], role="Operator", timeout=30)
            waits.append(time.monotonic() - start)
            if studio.hello[0] != "HandshakeResponse": failed.append(studio.hello)
            studio.s.close()
        except (OSError, TimeoutError, wire.Gone) as error: failed.append(repr(error))
    time.sleep(3)  # long enough to judge the frame rate
    rate = (frame_now() - frames) / (time.monotonic() - began)
    crowd.end()
    check("control port: 200 clients with %s do not keep the operator out" % name, not failed and max(waits) < 5 and rate > 24, "waited %s s; %s; %d closed; %.1f frames/s" % (["%.2f" % w for w in waits], failed, crowd.closed, rate))
    check("control port: clients with %s are told nothing" % name, crowd.heard == b"", crowd.heard[:200])
    time.sleep(1)


def knock(token):
    """What the control port says to a token before it hangs up or half a second has passed."""
    s = socket.create_connection(("127.0.0.1", DOOR), timeout=5)
    out = b""
    try:
        s.sendall(b"Bearer " + token.encode() + b"\n")
        s.settimeout(0.5)
        while True:
            part = s.recv(65536)
            if not part: return "closed", out
            out += part
    except socket.timeout: return "open", out
    except OSError: return "closed", out
    finally: s.close()


# A burst of good tokens empties the allowance; the wrong ones between them must look as they always do.
seen = {"good": set(), "wrong": set()}
def many(kind, token, times):
    for _ in range(times):
        how, said = knock(token)
        seen[kind].add((how, "session_limit" in said.decode("utf-8", "replace"), said == b""))
idle = knock("y" * 40)
crew = [threading.Thread(target=many, args=(("good", show.keys["VIEWER"], 6) if n % 4 else ("wrong", "z" * 40, 12))) for n in range(60)]
for t in crew: t.start()
for t in crew: t.join()
check("control port: a good token that comes too early is told so", ("closed", True, False) in seen["good"], seen["good"])
check("control port: a wrong token is told nothing, busy or not", idle == ("closed", b"") and seen["wrong"] == {("closed", False, True)}, (idle, seen["wrong"]))
time.sleep(1)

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
