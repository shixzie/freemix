"""Real peers for freemix-data-probe, and what the titles must show. Run by data_feeds.sh.

NAMED says that this runs beside an /etc/hosts, a list of authorities and a network of its own. Without that there is no HTTPS, no TLS and no name."""
import atexit, hashlib, hmac, http.client, http.server, json, os, re, secrets, signal, socket, sqlite3, ssl, struct, subprocess, sys, threading, time, zlib, base64

SHARED, RUN, PROBE = os.environ["SHARED"], os.environ["RUN"], os.environ.get("PROBE", "")
PORT = 8099
NAMED, SQL = os.environ.get("NAMED") == "1", os.environ.get("SQL", "").split()
ROOT = os.getuid() == 0
BEARER, PUSH, OTHER = secrets.token_hex(24), secrets.token_hex(24), secrets.token_hex(24)
DB, BARE, BAD, CHAT = ("Pg own " + secrets.token_hex(8) for _ in range(4))
SECRETS = {"BEARER": BEARER, "PUSH": PUSH, "DB": DB, "DBTLS": DB + "t", "DBSLOW": DB + "s", "DBMISS": DB + "m", "DBREB": DB + "r", "DBUNN": DB + "u", "BARE": BARE, "BARETLS": BARE + "t", "BAD": BAD, "CHAT": CHAT}
FILES = os.path.join(SHARED, "files")
subprocess.run(["rm", "-rf", FILES]); os.makedirs(FILES)
events, lock = [], threading.Condition()
signal.signal(signal.SIGTERM, lambda *_: sys.exit(143))  # so that whatever ends this also ends what it started


def passed(text): print("PASS " + text, flush=True)


def fail(text):
    print("FAIL " + text)
    with lock:
        for at, line in events[-40:]: print("  %.2f %s" % (at - began, line))
    try: print(open(os.path.join(RUN, "probe.err")).read()[-1500:])
    except OSError: pass
    sys.exit(1)


def expect(good, text):
    if not good: fail(text)


def mark():
    with lock: return len(events)


def wait(pattern, since=0, seconds=25.0, why=""):
    """The first line from `since` on that matches."""
    end = time.monotonic() + seconds
    with lock:
        at = since
        while True:
            while at < len(events):
                if re.search(pattern, events[at][1]): return events[at]
                at += 1
            left = end - time.monotonic()
            if left <= 0: break
            lock.wait(left)
    fail("%s: no line matches %s" % (why, pattern))


def shows(title, value, since=0, seconds=25.0, why=""): return wait(r"^title %d rev=\d+ .*%s" % (title, value), since, seconds, why or "title %d" % title)


def last(pattern):
    with lock:
        for _, line in reversed(events):
            if re.search(pattern, line): return line
    return ""


# ---- the HTTPS server ----------------------------------------------------
class State:
    pages, tags, dates, hits, unchanged, mode, auth = {}, {}, {}, {}, {}, {}, []


def png(red):
    raw = b"".join(b"\0" + bytes([red, 1, 1]) * 8 for _ in range(8))
    def chunk(kind, data): return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", struct.pack(">IIBBBBB", 8, 8, 8, 2, 0, 0, 0)) + chunk(b"IDAT", zlib.compress(raw)) + chunk(b"IEND", b"")


class Web(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"
    def log_message(self, *a): pass
    def answer(self, status, body=b"", headers=()):
        self.send_response(status)
        for k, v in headers: self.send_header(k, v)
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)
    def do_GET(self):
        path, host = self.path, self.headers.get("Host", "").split(":")[0]
        key = host.split(".")[0] + path
        State.hits.setdefault(key, []).append(time.monotonic())
        if self.headers.get("Authorization"): State.auth.append((key, self.headers["Authorization"]))
        mode = State.mode.get(path, "")
        try:
            if mode == "503": return self.answer(503, b"busy")
            if mode == "slow":
                self.send_response(200); self.send_header("Content-Length", "500"); self.end_headers(); self.wfile.write(b"["); self.wfile.flush()
                time.sleep(9); self.close_connection = True; return
            if mode == "cut":
                self.send_response(200); self.send_header("Content-Length", "500"); self.end_headers(); self.wfile.write(State.pages[path][:20]); self.wfile.flush()
                self.close_connection = True; self.connection.settimeout(1)
                self.connection.unwrap().close()  # TLS ends in order, so only the length tells
                return
            if mode == "big": return self.answer(200, b"[" + b" " * 300000 + b"]")
            if key == "feeds/sheet": return self.answer(307, headers=[("Location", "https://cdn.example.test/sheet.csv?sig=1")])
            if key == "feeds/escape": return self.answer(302, headers=[("Location", "https://other.example.test/score.json")])
            if path.startswith("/sheet.csv"): path = "/sheet.csv"
            body = State.pages.get(path)
            if body is None: return self.answer(404)
            tag, date = State.tags.get(path), State.dates.get(path)
            if (tag and self.headers.get("If-None-Match") == tag) or (not tag and date and self.headers.get("If-Modified-Since") == date):
                State.unchanged[path] = State.unchanged.get(path, 0) + 1
                self.send_response(304); self.end_headers(); return
            self.answer(200, body, [("ETag", tag)] * bool(tag) + [("Last-Modified", date)] * bool(date))
        except OSError:
            self.close_connection = True


def put(path, text, tag=None, date=None):
    State.pages[path], State.tags[path], State.dates[path] = text.encode() if isinstance(text, str) else text, tag, date


def serve_web(port, leaf):
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    context.load_cert_chain(os.path.join(SHARED, leaf + ".crt"), os.path.join(SHARED, leaf + ".key"))
    server = http.server.ThreadingHTTPServer((os.environ.get("WEB_ADDR", "127.0.0.1"), port), Web, bind_and_activate=False)
    server.allow_reuse_address = True
    server.daemon_threads = True
    server.handle_error = lambda *a: None
    server.server_bind(); server.server_activate()
    server.socket = context.wrap_socket(server.socket, server_side=True, do_handshake_on_connect=False)
    threading.Thread(target=server.serve_forever, daemon=True).start()


# ---- line and WebSocket streams, from the standard library --------------
class Stream:
    def __init__(self, port, web=False):
        self.web, self.peers, self.count = web, [], 0
        self.listener = socket.socket(); self.listener.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        self.listener.bind(("127.0.0.1", port)); self.listener.listen(8)
        threading.Thread(target=self.run, daemon=True).start()
    def run(self):
        while True:
            peer, _ = self.listener.accept()
            if self.web:
                head = b""
                while b"\r\n\r\n" not in head: head += peer.recv(4096)
                key = re.search(rb"(?i)sec-websocket-key: *(\S+)", head).group(1)
                good = base64.b64encode(hashlib.sha1(key + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11").digest())
                peer.sendall(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: " + good + b"\r\n\r\n")
            self.count += 1
            self.peers.append(peer)
    def send(self, text):
        body = text.encode()
        if self.web: body = b"\x81" + (bytes([len(body)]) if len(body) < 126 else b"\x7e" + struct.pack(">H", len(body))) + body
        else: body += b"\n"
        self.peers[-1].sendall(body)
    def drop(self): self.peers[-1].shutdown(socket.SHUT_RDWR); self.peers[-1].close()
    def ready(self, count):
        end = time.monotonic() + 15
        while self.count < count:
            if time.monotonic() > end: fail("the probe did not connect to a stream")
            time.sleep(0.02)


# ---- PostgreSQL, SQLite, workbooks, IRC ----------------------------------
def psql(sql):
    subprocess.run([os.environ["PGBIN"] + "/psql", "-q", "-v", "ON_ERROR_STOP=1", "-h", "127.0.0.1", "-p", "5544", "-U", "postgres", "-d", "postgres"], input=sql, text=True, check=True, stdout=subprocess.DEVNULL)


def sqlite(sql): subprocess.run(["sqlite3", os.path.join(FILES, "show.db")], input=sql, text=True, check=True, stdout=subprocess.DEVNULL)


def workbook(points):
    import openpyxl
    book = openpyxl.Workbook(); sheet = book.active; sheet.title = "Cover"; sheet.append(["Nothing here"])
    teams = book.create_sheet("Teams"); teams.append(["Team", "Points"]); teams.append(["Águilas & Co", points])
    place = os.path.join(SHARED, "new.xlsx"); book.save(place); return place


class Irc:
    def __init__(self):
        conf = os.path.join(SHARED, "ngircd.conf")
        with open(conf, "w") as f:
            f.write("[Global]\nName = irc.example.test\nInfo = test\nListen = 127.0.0.1%s\nPorts = 6677\n%s[Limits]\nMaxConnectionsIP = 20\nMaxPenaltyTime = 0\nPingTimeout = 5\nPongTimeout = 5\n[Options]\nDNS = no\nIdent = no\nPAM = no\n[SSL]\nCertFile = %s/ca-leaf.crt\nKeyFile = %s/irc.key\nPorts = 6697\n" % ("," + os.environ["LAN_ADDR"] if NAMED else "", "ServerUID = irc\nServerGID = irc\n" if ROOT else "", SHARED, SHARED))
        key = os.path.join(SHARED, "irc.key")
        subprocess.run(["install", "-m", "600", *(["-o", "irc"] if ROOT else []), os.path.join(SHARED, "ca-leaf.key"), key], check=True)
        self.conf = conf; self.process = None; atexit.register(lambda: self.process and self.process.kill()); self.start()
    def start(self):
        self.process = subprocess.Popen(["ngircd", "-n", "-f", self.conf], stdout=open(os.path.join(RUN, "ngircd.log"), "a"), stderr=subprocess.STDOUT)
        end = time.monotonic() + 10
        while True:
            try: self.s = socket.create_connection(("127.0.0.1", 6677)); break
            except OSError:
                if time.monotonic() > end: fail("ngircd did not start: " + open(os.path.join(RUN, "ngircd.log")).read()[-600:])
                time.sleep(0.1)
        self.data = b""
        self.s.sendall(b"NICK caster\r\nUSER caster 0 * :Caster\r\nJOIN #show\r\n"); self.until(rb" 366 ")
        threading.Thread(target=self.pump, args=(self.s,), daemon=True).start()
    def until(self, pattern):
        while not re.search(pattern, self.data):
            got = self.s.recv(4096)
            if not got: fail("ngircd closed the caster's connection")
            self.data += got
    def pump(self, s):
        try:
            while True:
                got = s.recv(4096)
                if not got: return
                self.data += got
                for line in got.split(b"\r\n"):
                    if line.startswith(b"PING"): s.sendall(line.replace(b"PING", b"PONG", 1) + b"\r\n")
        except OSError: pass
    def joined(self, nick):
        end = time.monotonic() + 20
        while time.monotonic() < end:
            self.data = b""; self.s.sendall(b"NAMES #show\r\n"); time.sleep(0.2)
            if nick.encode() in self.data: return
        fail("%s did not join" % nick)
    def say(self, text): self.s.sendall(("PRIVMSG #show :%s\r\n" % text).encode())
    def stop(self): self.process.kill(); self.process.wait(); self.s.close()


# ---- the launch file -----------------------------------------------------
sources, titles = [], []


def source(name, title, fields, row=0, **more):
    base = {"id": name, "interval_ms": 1000, "stale_ms": 4000}
    base.update(more); sources.append(base)
    titles.append({"id": "m-" + name, "source": name, "input": title, "template": "asset://titles/t%d.fmtitle" % title, "row": row,
                   "fields": [{"field": i + 1, "column": c, "kind": k} for i, (c, k) in enumerate(fields)]})


def web(path, **more): return dict({"url": "https://feeds.example.test" + path}, **more)
def pg(user, env, sealed, query): return {"host": "db.example.test" if sealed else "127.0.0.1", "port": 5544, "tls": sealed, "private": True, "user": user, "database": "postgres", "secret_env": "FREEMIXD_FEED_" + env, "query": query, "max_rows": 5}


SCORE = [("home", "text"), ("score", "number")]
GAME = "SELECT home, score FROM game ORDER BY id"
source("json", 11, SCORE, https=web("/score.json", secret_env="FREEMIXD_FEED_BEARER"), format="json")
source("xml", 12, SCORE, https=web("/rows.xml"), format="xml", rows_xpath="/league/game")
source("sheet", 13, SCORE, https=web("/sheet"), format="csv", redirect_host="cdn.example.test")
source("escape", 14, SCORE, https=web("/escape"), format="json", redirect_host="cdn.example.test")
source("slow", 15, SCORE, https=web("/slow.json"), format="json")
source("cut", 16, SCORE, https=web("/cut.json"), format="json")
source("burst", 17, SCORE, https=web("/burst.json"), format="json")
source("big", 18, SCORE, https=web("/big.json"), format="json", max_bytes=100000)
source("untrusted", 19, SCORE, https={"url": "https://feeds.example.test:8444/score.json"}, format="json")
source("push", 20, SCORE, push={"token_env": "FREEMIXD_FEED_PUSH"}, format="json", stale_ms=60000)
source("pg", 21, SCORE, postgres=pg("feed", "DB", False, GAME))
source("pgtls", 22, SCORE, postgres=pg("feedt", "DBTLS", True, GAME))
source("pgslow", 23, SCORE, postgres=pg("feeds", "DBSLOW", False, "SELECT 'x' AS home, 1 AS score FROM pg_sleep(60)"), stale_ms=60000, interval_ms=30000)
source("pgbare", 24, SCORE, postgres=pg("bare", "BARE", False, GAME))
source("pgbad", 25, SCORE, postgres=pg("feedb", "BAD", False, GAME))
source("sqlite", 26, SCORE, file={"root": FILES, "path": "show.db"}, format="sqlite", table={"name": "game", "columns": ["home", "score"], "only": {"column": "live", "value": "yes"}, "max_rows": 5}, interval_ms=200)
source("xlsx", 27, [("Team", "text"), ("Points", "number")], file={"root": FILES, "path": "teams.xlsx"}, format="xlsx", sheet_index=1, interval_ms=200)
source("ods", 28, [("Team", "text"), ("Points", "number")], file={"root": FILES, "path": "teams.ods"}, format="ods", sheet="Teams", interval_ms=200)
source("irc", 29, [("nick", "text"), ("text", "text")], stream={"kind": "irc", "host": "127.0.0.1", "port": 6677, "tls": False, "private": True, "nick": "fmplain", "channels": ["#show"]})
source("irctls", 30, [("nick", "text"), ("text", "text")], stream={"kind": "irc", "host": "irc.example.test", "port": 6697, "private": True, "nick": "fmsealed", "channels": ["#show"]})
source("lines", 31, [("text", "text")], stream={"kind": "lines", "host": "127.0.0.1", "port": 7001, "tls": False, "private": True, "keep": 3})
source("ws", 32, SCORE, stream={"kind": "websocket", "host": "127.0.0.1", "port": 7002, "tls": False, "private": True, "path": "/live"})
source("pgmiss", 34, SCORE, postgres=pg("feedm", "DBMISS", False, "SELECT home, score FROM nowhere"))
# A name for this machine itself, and an address that the server's certificate does not name.
source("rebind", 35, SCORE, postgres=dict(pg("feedr", "DBREB", True, GAME), host="away.example.test"))
source("unnamed", 36, SCORE, postgres=dict(pg("feedu", "DBUNN", True, GAME), host=os.environ["LAN_ADDR"]))
source("rules", 37, [("points", "text"), ("start", "text")], file={"root": FILES, "path": "rules.csv"}, format="csv", interval_ms=200)
titles[-1]["fields"][0].update(fallback="TBC", rule={"format": {"decimals": 2, "thousands": ".", "point": ","}})
titles[-1]["fields"][1].update(fallback="TBC", rule={"date": {"pattern": "%d.%m.%Y %H:%M", "utc_offset": "+01:00"}})
titles[-1]["elements"] = [{"element": 4, "column": "live", "off_word": "no"}]
source("logo", 33, [("name", "text"), ("logo", "image")], file={"root": FILES, "path": "logos.csv"}, format="csv", interval_ms=200, pictures={"hosts": ["cdn.example.test"], "folder": FILES})

if not NAMED:
    over = {"json", "xml", "sheet", "escape", "slow", "cut", "burst", "big", "untrusted", "pgtls", "irctls", "rebind", "unnamed", "logo"}
    sources, titles = [s for s in sources if s["id"] not in over], [t for t in titles if t["source"] not in over]


def score(home, n): return json.dumps([{"home": home, "score": n}, {"home": "Second", "score": 77}])


for name in ("slow", "cut", "burst", "big"): put("/%s.json" % name, score("Good", 1))
put("/score.json", score("Águilas", 1), tag='"one"')
put("/rows.xml", "<league><game><home>Reds &amp; Co</home><score>3</score></game></league>", date="Thu, 24 Dec 2026 00:00:00 GMT")
put("/sheet.csv", "home,score\r\n\"Owls, North\",4\r\n")
put("/ana.png", png(203))
if NAMED: serve_web(443, "ca-leaf"); serve_web(8444, "wrong-leaf")
psql("SET client_min_messages = warning; DROP TABLE IF EXISTS game; DROP ROLE IF EXISTS feed, feedt, feeds, feedm, bare, feedb; CREATE TABLE game(id int, home text, score bigint); INSERT INTO game VALUES (1,'Ñandú',12),(2,'Reds',7);"
     + "".join("CREATE ROLE %s LOGIN PASSWORD '%s'; GRANT SELECT ON game TO %s;" % (u, p, u) for u, p in
               [("feed", DB), ("feedt", DB + "t"), ("feeds", DB + "s"), ("feedm", DB + "m"), ("bare", BARE), ("feedb", BAD + "x")]))
# The name comes after more text than fits on one page, so it is on an overflow page.
sqlite("PRAGMA page_size=512; PRAGMA journal_mode=WAL; CREATE TABLE game(id INTEGER PRIMARY KEY, notes TEXT, home TEXT, score INT, live TEXT);"
       "INSERT INTO game VALUES(1,printf('%.6000c','x'),'Off',1,'no'),(2,printf('%.6000c','y'),'Lynx',5,'yes');")
os.replace(workbook(12), os.path.join(FILES, "teams.xlsx"))
subprocess.run(["soffice", "-env:UserInstallation=file://" + SHARED + "/office", "--headless", "--convert-to", "ods", "--outdir", FILES, os.path.join(FILES, "teams.xlsx")], check=True, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
open(os.path.join(FILES, "logos.csv"), "w").write("name,logo\nAna,https://cdn.example.test/ana.png\nBo,bo.png\nCy,https://127.0.0.1/ana.png\n")
open(os.path.join(FILES, "rules.csv"), "w").write("points,start,live\n1234.565,2026-12-28T23:30:00Z,yes\n")
open(os.path.join(FILES, "bo.png"), "wb").write(png(90))
irc, lines, ws = Irc(), Stream(7001), Stream(7002, True)


def my(kind, text):
    """One statement at the MySQL or MariaDB server that data_feeds.sh started for the daemon."""
    r = subprocess.run(["sh", "-c", '. tools/e2e/data_lib.sh; sql_client "$1" "$2" --default-character-set=utf8mb4', "sh", kind, os.path.join(SHARED, kind)], input=text, text=True, capture_output=True)
    if r.returncode: fail("%s: %s" % (kind, r.stderr[-500:]))


began = time.monotonic()
if os.environ.get("FM_DAEMON"):  # the same peers and sources, in front of the real daemon
    SECRETS.update(MYSQL="My own - " + secrets.token_hex(10), MARIA="Ma-" + secrets.token_hex(10))
    HERE = {"push", "pg", "sqlite", "xlsx", "irc", "ws"} | ({"json"} if NAMED else set()) | ({"mysql"} if "mysql84" in SQL else set()) | ({"maria"} if "mariadb" in SQL else set())
    for kind, word, home, n in (("mysql84", SECRETS["MYSQL"], "Zürich", 21), ("mariadb", SECRETS["MARIA"], "İzmir", 14)):
        if kind not in SQL: continue
        how = "VIA mysql_native_password USING PASSWORD('%s')" if kind == "mariadb" else "WITH caching_sha2_password BY '%s'"
        my(kind, "DROP DATABASE IF EXISTS showdb; DROP USER IF EXISTS feed; CREATE DATABASE showdb CHARACTER SET utf8mb4; CREATE TABLE showdb.game(id INT, home VARCHAR(40), score BIGINT);"
           "INSERT INTO showdb.game VALUES (1,'%s',%d); CREATE USER feed IDENTIFIED %s REQUIRE SSL; GRANT SELECT ON showdb.* TO feed;" % (home, n, how % word))
    import data_daemon
    try: data_daemon.run(sys.modules[__name__])
    finally: irc.process.kill()
    sys.exit(0)

config = os.path.join(SHARED, "feeds.json")
with open(config, "w") as f: json.dump({"version": 1, "sources": sources, "titles": titles}, f)
os.chmod(config, 0o600)
env = {k: v for k, v in os.environ.items() if not k.startswith(("FREEMIX", "PG"))}
env.update({"FREEMIXD_FEED_" + k: v for k, v in SECRETS.items()})
began = time.monotonic()
probe = subprocess.Popen([PROBE, "--feeds", config, "--project", os.path.join(RUN, "show.freemix"), "--port", str(PORT), "--seconds", "240"],
                         stdout=subprocess.PIPE, stderr=open(os.path.join(RUN, "probe.err"), "w"), env=env, text=True)


def follow():
    with open(os.path.join(RUN, "probe.out"), "w") as log:
        for line in probe.stdout:
            log.write(line)
            with lock:
                events.append((time.monotonic(), line.rstrip("\n"))); lock.notify_all()


threading.Thread(target=follow, daemon=True).start()
serial = 0


def call(path, body, headers={}):
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10)
    c.request("POST", path, body, headers); r = c.getresponse(); out = r.read().decode(); c.close(); return r.status, out


def ask(question):
    status, text = call("/ask", json.dumps({"request_id": "q", "ask": question}))
    expect(status == 200, "a desk question was answered %d %s" % (status, text))
    kind, body = next(iter(json.loads(text)["reply"].items())); return kind, body


def diagnostics():
    out, start = {}, 0
    while True:
        page = ask({"Sources": {"start": start}})[1]
        for row in page["rows"]: out[row["id"]] = row
        start += len(page["rows"])
        if start >= page["total"] or not page["rows"]: return out


def mapping(name):
    start = 0
    while True:
        page = ask({"Mappings": {"start": start}})[1]
        for row in page["rows"]:
            if row["id"] == name: return row
        start += len(page["rows"])
        if not page["rows"]: fail("no mapping " + name)


def order(name, change):
    row = mapping(name)
    return ask({"Change": {"order": {"run": 1, "mapping": name, "input": row["input"], "generation": row["detail"]["generation"], "serial": row["detail"]["serial"], "change": change}}})


# ---- HTTPS, and failures that must keep the last good row
def over_https():
    shows(11, '1="Águilas" 2=1$', why="JSON"); shows(12, '1="Reds & Co" 2=3$', why="XML"); shows(13, '1="Owls, North" 2=4$', why="CSV")
    passed("HTTPS: JSON, XML and CSV rows from a server with its own CA reach their titles")
    expect(State.auth and all(k == "feeds/score.json" and v == "Bearer " + BEARER for k, v in State.auth), "the bearer went elsewhere: %r" % [k for k, _ in State.auth])
    expect(State.hits.get("cdn/sheet.csv?sig=1"), "the redirect was not followed")
    wait("^source escape .*fault=redirect_refused", why="escape"); expect(not State.hits.get("other/score.json"), "the refused redirect was followed")
    passed("HTTPS: one redirect to the granted host is followed, one elsewhere is refused, and the secret stays with its own address")
    wait("^source untrusted .*fault=tls", why="untrusted"); passed("HTTPS: a certificate from an unknown CA is refused")
    end = time.monotonic() + 12
    while min(State.unchanged.get("/score.json", 0), State.unchanged.get("/rows.xml", 0)) < 2 and time.monotonic() < end: time.sleep(0.1)
    expect(State.unchanged.get("/score.json", 0) >= 2 and State.unchanged.get("/rows.xml", 0) >= 2, "no 304 was sent: %r" % State.unchanged)
    before = mark(); put("/score.json", score("Águilas", 2), tag='"two"'); put("/rows.xml", "<league><game><home>Reds</home><score>9</score></game></league>", date="Thu, 24 Dec 2026 00:01:00 GMT")
    put("/sheet.csv", "home,score\r\nOwls,5\r\n")
    shows(11, "2=2$", before); shows(12, '1="Reds" 2=9$', before); shows(13, '1="Owls" 2=5$', before)
    passed("HTTPS: ETag and Last-Modified answers of 304 keep the rows, and changed bodies replace them")

    # ---- failures that must keep the last good row
    for name, title in (("slow", 15), ("cut", 16), ("burst", 17), ("big", 18)): shows(title, '1="Good" 2=1$')
    before = mark(); State.hits["feeds/burst.json"] = []
    State.mode.update({"/slow.json": "slow", "/cut.json": "cut", "/burst.json": "503", "/big.json": "big"})
    wait("^source slow .*fault=timeout", before, why="slow"); wait("^source cut .*fault=unreachable", before, why="cut")
    wait("^source burst .*fault=http_503", before, why="burst"); wait("^source big .*fault=too_large", before, why="big")
    wait("^source burst (stale|unavailable) .*alarm=true", before, why="alarm")
    time.sleep(3)
    told = diagnostics()["burst"]
    detail = told["detail"]
    expect(told["status"] in ("stale", "unavailable") and detail["alarm"] and detail["fault"] == "http_503" and detail["rows"] == 2 and detail["age_ms"] >= 4000 and detail["failures"] >= 3
           and detail["failed_ms"] < 9000 and detail["next_read_ms"] is not None, "diagnostics: %r" % told)
    hits = State.hits["feeds/burst.json"]; gaps = [b - a for a, b in zip(hits, hits[1:])]
    expect(len(gaps) >= 2 and gaps[0] >= 0.9 and gaps[-1] > gaps[0] * 1.5, "no backoff: %r" % gaps)
    with lock: since = [line for _, line in events[before:]]
    expect(not any(re.match(r"title 1[5678] ", line) for line in since), "a failure changed a title")
    passed("HTTPS: slow, cut, 5xx and oversized answers keep the last good row, wait longer each time and raise the alarm (gaps %s s)" % ", ".join("%.1f" % g for g in gaps))
    before = mark(); State.mode.clear()
    for name in ("slow", "cut", "burst", "big"): put("/%s.json" % name, score("Back", 2))
    for title in (15, 16, 17, 18): shows(title, '1="Back" 2=2$', before, 45)
    wait("^source burst fresh fault=none .*alarm=false", before); passed("HTTPS: every source recovers by itself and its alarm ends")


try:
    wait("^ready %d" % len(sources), why="the probe did not start")
    if NAMED: over_https()

    # ---- signed pushes
    def push(body, stamp=None, key=PUSH, signature=None):
        stamp = stamp or int(time.time() * 1000)
        text = body.encode()
        signature = signature or hmac.new(key.encode(), PREFIX % (b"push", stamp) + text, "sha256").hexdigest()
        return call("/v1/data/push", text, {"X-FreeMix-Timestamp": str(stamp), "X-FreeMix-Signature": signature})[0], stamp, signature
    PREFIX = b"freemix-data-push-v1\n%s\n%d\n"
    status, stamp, signature = push(score("Pushed", 1)); expect(status == 202, "a valid push got %d" % status); shows(20, '1="Pushed" 2=1$')
    time.sleep(0.4); again = push(score("Pushed", 1), stamp, signature=signature)[0]
    time.sleep(0.4); forged = push(score("Forged", 9), key=OTHER)[0]
    time.sleep(0.4); old = push(score("Old", 9), int(time.time() * 1000) - 120000)[0]
    expect((again, forged, old) == (409, 401, 409), "pushes got %r" % ((again, forged, old),))
    time.sleep(0.4); before = mark(); expect(push(score("Pushed", 2))[0] == 202, "the next push"); shows(20, '1="Pushed" 2=2$', before)
    expect(not last("Forged|Old"), "a refused push reached a title"); passed("push: a signed body is taken once; replayed, wrongly signed and old ones are refused")

    # ---- PostgreSQL
    logins = [21, 22] if NAMED else [21]
    for n in logins: shows(n, '1="Ñandú" 2=12$')
    before = mark(); psql("UPDATE game SET score = 13 WHERE id = 1")
    for n in logins: shows(n, "2=13$", before)
    passed("PostgreSQL: a SELECT over SCRAM-SHA-256, %s, follows an UPDATE" % ("with and without TLS" if NAMED else "without TLS"))
    wait("^source pgbad .*fault=login_refused", why="wrong password"); wait("^source pgbare .*fault=login_needs_tls", why="open password")
    wait("^source pgslow .*fault=sql_57014", why="statement timeout"); wait("^source pgmiss .*fault=sql_42p01", why="missing table"); passed("PostgreSQL: a wrong password, a bare password without TLS, a long statement and a missing table are refused with their reasons")

    if NAMED:
        wait("^source rebind .*fault=denied", why="a name for this machine"); wait("^source unnamed .*fault=tls", why="an address without a certificate")
        passed("PostgreSQL: a name that leads to this machine is never dialled, and an address that the certificate does not name gets no login")

    # ---- files
    shows(26, '1="Lynx" 2=5$'); before = mark(); sqlite("PRAGMA wal_autocheckpoint=0; UPDATE game SET home='Lince', score=6 WHERE id=2;"); shows(26, '1="Lince" 2=6$', before)
    keep = sqlite3.connect(os.path.join(FILES, "show.db"), isolation_level=None); keep.execute("BEGIN"); keep.execute("UPDATE game SET score=99 WHERE id=2"); time.sleep(1.0)
    expect(not last("^title 26 .*2=99"), "an open transaction was shown"); before = mark(); keep.execute("UPDATE game SET score=7 WHERE id=2"); keep.execute("COMMIT")
    shows(26, "2=7$", before); expect(os.path.getsize(os.path.join(FILES, "show.db-wal")) > 0, "nothing was in the log"); keep.close()
    passed("SQLite: a row whose text is on overflow pages, a change still in the write-ahead log, and no row of an open transaction")
    shows(27, '1="Águilas & Co" 2=12$'); shows(28, '1="Águilas & Co" 2=12$'); before = mark()
    whole = open(workbook(13), "rb").read()
    with open(os.path.join(FILES, "teams.xlsx"), "wb") as f:
        for at in range(0, len(whole), 700): f.write(whole[at:at + 700]); f.flush(); time.sleep(0.05)
    shows(27, "2=13$", before); expect(not re.search("fault=parse", "\n".join(l for _, l in events[before:] if " xlsx " in l)), "a half-written workbook was parsed")
    passed("workbooks: openpyxl's .xlsx by sheet place and LibreOffice's .ods by name; one written slowly in place is read when whole")

    # ---- rules
    def game(live): open(os.path.join(FILES, "rules.csv"), "w").write("points,start,live\n1234.565,2026-12-28T23:30:00Z,%s\n" % live)
    ruled = '1="1.234,57" 2="29.12.2026 00:30" hidden='
    shows(37, ruled + "$"); game("No"); shows(37, ruled + "4,$"); before = mark(); game("yes"); shows(37, ruled + "$", before)
    passed("rules: a number with separators, a date in another time zone, and an element that a row hides and shows")

    # ---- chat and streams
    readers = {"fmplain": 29, "fmsealed": 30} if NAMED else {"fmplain": 29}
    def heard(text, shown, seconds=25.0):
        for nick in readers: irc.joined(nick)
        before = mark(); irc.say(text)
        for title in readers.values(): shows(title, shown, before, seconds)
    heard("Hola \x02mundo\x02 \x0304rojo", '1="caster" 2="Hola mundo rojo"'); time.sleep(12); heard("Still here", "Still here")
    passed("IRC: ngircd %s; the newest message is on the title, formatting is gone, and server pings are answered" % ("with and without TLS" if NAMED else "without TLS"))
    before = mark(); irc.stop(); wait("^source irc .*fault=(unreachable|cancelled)", before, why="irc gone"); irc.start(); heard("Back again", "Back again", 60)
    passed("IRC: after the server ended and came back, %s joined again by itself" % " and ".join(readers))
    lines.ready(1); ws.ready(1); before = mark(); lines.send("one"); shows(31, '1="one"$', before); lines.send("x" * 9000); lines.send("two"); shows(31, '1="two"$', before)
    ws.send(score("Web", 4)[1:-1].split("}, ")[0] + "}"); shows(32, '1="Web" 2=4$', before); before = mark(); lines.drop(); ws.drop(); lines.ready(2); ws.ready(2)
    lines.send("three"); ws.send('{"home":"Web","score":5}'); shows(31, '1="three"$', before); shows(32, "2=5$", before)
    passed("streams: lines and WebSocket messages reach titles, a line that is too long is dropped, and lost connections are made again")

    # ---- pictures, preview and orders
    if NAMED:
        shows(33, '1="Ana" 2="asset://freemix-live/feed/[0-9a-f]'); wait("^picture 33 cb0101", why="the logo was not drawn")
        kind, _ = order("m-logo", {"Row": {"row": 1}}); expect(kind == "Taken", "row order: " + kind); wait("^picture 33 5a0101", why="the file's logo was not drawn")
        before = mark(); order("m-logo", {"Row": {"row": 2}}); shows(33, '1="Cy" 2="asset://freemix-live/feed/none"', before); expect(not State.hits.get("127/ana.png"), "a private address was read")
        passed("pictures: a logo over HTTPS and one from the granted folder are drawn on the title; a private address is refused")
    desk, title, now, then = ("m-json", 11, ["Águilas", "2"], ["Second", "77"]) if NAMED else ("m-pg", 21, ["Ñandú", "13"], ["Reds", "7"])
    for _ in range(40):
        kind, seen = ask({"Preview": {"mapping": desk, "row": 1}}); expect(kind == "Preview", kind); seen = seen["preview"]
        if seen["ready"]: break
        time.sleep(0.05)
    expect(seen["ready"] and seen["rows"] == 2 and [f["value"] for f in seen["fields"]] == then and [f["shown"] for f in seen["fields"]] == now, "preview: %r" % seen)
    expect('1="%s"' % then[0] not in last("^title %d " % title), "the preview changed the title"); before = mark(); order(desk, {"Row": {"row": 1}}); shows(title, '1="%s" 2=%s$' % tuple(then), before)
    passed("desk: a preview shows the row beside what is on air and changes nothing; selecting the row then does")
    rows = diagnostics(); expect(len(rows) == len(sources) and rows["pgmiss"]["detail"]["fault"] == "sql_42p01" and rows["pgbad"]["detail"]["fault"] == "login_refused" and rows["push"]["detail"]["refused_pushes"] >= 1, "diagnostics")
    before_reads = rows["xlsx"]["detail"]["reads"]; kind, _ = order("m-xlsx", "Refresh"); expect(kind == "Taken", "refresh: " + kind); time.sleep(1)
    expect(diagnostics()["xlsx"]["detail"]["reads"] > before_reads, "the refresh read nothing")
    passed("desk: every source tells its state and reason, and a refresh is taken")

    # ---- secrets
    shown = open("/proc/%d/cmdline" % probe.pid).read() + open(os.path.join(RUN, "probe.out")).read() + open(os.path.join(RUN, "probe.err")).read() + open(config).read() + json.dumps(rows)
    expect(not any(v in shown for v in SECRETS.values()), "a secret was shown"); passed("no secret is in the launch file, the command line, the output or an answer")
    expect(probe.poll() is None, "the probe ended")
finally:
    probe.kill(); probe.wait(); irc.process.kill()
