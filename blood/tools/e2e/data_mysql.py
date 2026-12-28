"""One real MySQL or MariaDB server behind freemix-data-probe. Run by data_mysql.sh."""
import base64, http.client, json, os, re, secrets, socket, subprocess, sys, threading, time, zlib

SHARED, RUN, PROBE, KIND, DIR, DBPORT = (os.environ[k] for k in ("SHARED", "RUN", "PROBE", "KIND", "DIR", "DBPORT"))
DBPORT, RELAY, PORT, MARIA = int(DBPORT), int(DBPORT) + 1, 8098, KIND == "mariadb"
events, lock, began = [], threading.Condition(), time.monotonic()


def passed(text): print("PASS %s: %s" % (KIND, text), flush=True)


def fail(text):
    print("FAIL %s: %s" % (KIND, text))
    with lock:
        for at, line in events[-40:]: print("  %.2f %s" % (at - began, line))
    print(open(RUN + "/probe.err").read()[-1500:] if os.path.exists(RUN + "/probe.err") else "")
    sys.exit(1)


def mark():
    with lock: return len(events)


def wait(pattern, since=0, seconds=30.0):
    end = time.monotonic() + seconds
    with lock:
        at = since
        while True:
            while at < len(events):
                if re.search(pattern, events[at][1]): return events[at][0]
                at += 1
            left = end - time.monotonic()
            if left <= 0: break
            lock.wait(left)
    fail("no line matches " + pattern)


def shell(command, *args, text=None):
    r = subprocess.run(["sh", "-c", '. tools/e2e/data_lib.sh; ' + command, "sh", *args], input=text, text=True, capture_output=True)
    if r.returncode: fail("%s: %s %s" % (command, r.stdout[-800:], r.stderr[-800:]))
    return r.stdout


def sql(text): return shell('sql_client "$1" "$2" -N --default-character-set=utf8mb4', KIND, DIR, text=text)


# ---- logins, tables and the relay -----------------------------------------
names = ["nat", "natt", "bad", "slow", "miss", "wipe", "wide", "need", "relay", "strip", "lie", "mute"] + ([] if MARIA else ["sha", "shat", "cold"])
SECRETS = {n: "My-" + secrets.token_hex(10) for n in names}
SECRETS["relay"] = "relay-Password-1"  # also in the recorded flights
OLD, NEW = "mysql_native_password", "caching_sha2_password"
plugin = {n: NEW if n in ("sha", "shat", "cold") or (n == "relay" and not MARIA) else OLD for n in names}


def login(n):
    word = SECRETS[n] + ("x" if n == "bad" else "")
    how = "IDENTIFIED VIA %s USING PASSWORD('%s')" % (OLD, word) if MARIA else "IDENTIFIED WITH %s BY '%s'" % (plugin[n], word)
    return "CREATE USER '%s'@'%%' %s%s; GRANT SELECT, DELETE, EXECUTE ON showdb.* TO '%s'@'%%';" % (n, how, " REQUIRE SSL" if n == "need" else "", n)


sql("SET GLOBAL log_bin_trust_function_creators=1; CREATE DATABASE showdb CHARACTER SET utf8mb4; USE showdb;"
    "CREATE TABLE game(id INT PRIMARY KEY, home VARCHAR(40), score BIGINT, ratio DOUBLE, price DECIMAL(12,3), live TINYINT(1), note TEXT, at DATETIME, flags BIT(10), raw VARBINARY(8), big BIGINT UNSIGNED);"
    "INSERT INTO game VALUES (1,'Ñandú',12,0.5,10.5,1,NULL,'2026-03-05 19:30:00',b'1000000001',x'00ff',18446744073709551615),(2,'Reds',7,-2.25,0,0,'','2026-03-05 21:00:00',b'0','ok',3);"
    "CREATE FUNCTION wipe() RETURNS INT DETERMINISTIC MODIFIES SQL DATA BEGIN DELETE FROM showdb.game; RETURN 1; END".replace("BEGIN DELETE FROM showdb.game; RETURN 1; END", "BEGIN DELETE FROM showdb.game; RETURN 1; END//")
    .replace("CREATE FUNCTION", "\nDELIMITER //\nCREATE FUNCTION") + "\nDELIMITER ;\n" + "".join(login(n) for n in names))


class Relay:
    """Passes bytes on. `mode` says what else it does; recorded flights are what the server said between two client messages."""
    def __init__(self, port, mode=""):
        self.mode, self.count, self.flights, self.heard = mode, 0, [], b""
        self.s = socket.socket(); self.s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1); self.s.bind(("", port)); self.s.listen(16)
        threading.Thread(target=self.run, daemon=True).start()
    def run(self):
        while True: threading.Thread(target=self.one, args=(self.s.accept()[0],), daemon=True).start()
    def one(self, peer):
        self.count += 1; mode, flights, said = self.mode, [b""], []
        try:
            up = socket.create_connection(("127.0.0.1", DBPORT))
            def back():
                try:
                    while got := peer.recv(65536): said.append(got); self.heard += got; flights.append(b""); up.sendall(got)
                except OSError: pass
                try: up.shutdown(socket.SHUT_RDWR)
                except OSError: pass
            first, rows = True, False
            while True:
                if first:
                    got = up.recv(65536)
                    if mode == "strip":  # the bit that offers TLS, two bytes after the salt's first part
                        at = got.index(b"\0", 5) + 1 + 4 + 8 + 1; got = got[:at + 1] + bytes([got[at + 1] & ~8]) + got[at + 2:]
                    threading.Thread(target=back, daemon=True).start(); first = False
                else: got = up.recv(65536)
                if not got: break
                if mode and any(b"FROM game" in s for s in said):
                    if mode == "stall": peer.sendall(got[:-20]); time.sleep(20); break
                    if mode == "cut": peer.sendall(got[:-20]); break
                    if mode == "file": peer.sendall(b"\x0c\0\0\x01\xfb/etc/passwd"); time.sleep(3); break
                    if mode == "number": got = got[:3] + b"\x07" + got[4:]
                    if mode == "long": got = b"\xff\xff\xff\x01" + got[4:]
                flights[-1] += got; peer.sendall(got)
            if not mode and not self.flights and len(flights) > 4: self.flights = flights
        except (OSError, ValueError): pass
        for s in (peer,):
            try: s.shutdown(socket.SHUT_RDWR)
            except OSError: pass
            s.close()


relay, strip, lie, mute = Relay(RELAY), Relay(RELAY + 1, "strip"), Relay(RELAY + 2, "file"), Relay(RELAY + 3)

# ---- the launch file --------------------------------------------------------
GAME = "SELECT home, score FROM game ORDER BY id"
sources, titles, place = [], [], {}


def source(name, user, query=GAME, sealed=False, port=DBPORT, word=True, **more):
    title = 11 + len(sources); place[name] = title
    db = {"host": "db.example.test" if sealed else "127.0.0.1", "port": port, "tls": sealed, "private": True, "user": user, "database": "showdb", "secret_env": "FREEMIXD_FEED_" + user.upper(), "query": query, "max_rows": more.pop("max_rows", 5)}
    if word and not sealed: db["plain_login"] = True
    sources.append(dict({"id": name, "mysql": db, "interval_ms": 1000, "stale_ms": 4000}, **more))
    titles.append({"id": "m-" + name, "source": name, "input": title, "template": "asset://titles/t%d.fmtitle" % title, "row": 0,
                   "fields": [{"field": 1, "column": "home", "kind": "text"}, {"field": 2, "column": "score", "kind": "number"}]})


source("nat", "nat"); source("natt", "natt", sealed=True); source("bad", "bad"); source("miss", "miss", "SELECT home, score FROM nowhere")
source("slow", "slow", "SELECT 'x' AS home, COUNT(*) AS score FROM information_schema.COLUMNS a, information_schema.COLUMNS b, information_schema.COLUMNS c WHERE a.COLUMN_NAME < CONCAT(b.COLUMN_NAME, c.COLUMN_NAME)", stale_ms=60000, interval_ms=30000)
source("wipe", "wipe", "SELECT home, wipe() AS score FROM game"); source("wide", "wide", max_rows=1); source("need", "need")
source("relay", "relay", "SELECT id, home, score, ratio, price, live, note, at, flags, raw, big FROM game ORDER BY id", port=RELAY)
source("strip", "strip", sealed=True, port=RELAY + 1); source("lie", "lie", port=RELAY + 2); source("mute", "mute", port=RELAY + 3, word=False)
if not MARIA: source("sha", "sha"); source("shat", "shat", sealed=True); source("cold", "cold")
config = SHARED + "/mysql-feeds.json"
with open(config, "w") as f: json.dump({"version": 1, "sources": sources, "titles": titles}, f)
os.chmod(config, 0o600)
if not MARIA:
    # The server keeps a digest once it has seen the password over TLS; after that an open connection is enough.
    client = 'env MYSQL_PWD="$1" "$SQL_HOME/mysql84/usr/bin/mysql" --no-defaults --plugin-dir="$SQL_HOME/mysql84/usr/lib/mysql/plugin" -h 127.0.0.1 -P "$2" -u "$3" --ssl-mode=REQUIRED -e "SELECT 1"'
    for n in ("sha", "relay"): shell(client, SECRETS[n], str(DBPORT), n)
env = {k: v for k, v in os.environ.items() if not k.startswith(("FREEMIX", "PG", "MYSQL"))}
env.update({"FREEMIXD_FEED_" + k.upper(): v for k, v in SECRETS.items()})
probe = subprocess.Popen([PROBE, "--feeds", config, "--project", RUN + "/show.freemix", "--port", str(PORT), "--seconds", "180"], stdout=subprocess.PIPE, stderr=open(RUN + "/probe.err", "w"), env=env, text=True)


def follow():
    with open(RUN + "/probe.out", "w") as log:
        for line in probe.stdout:
            log.write(line)
            with lock: events.append((time.monotonic(), line.rstrip("\n"))); lock.notify_all()


threading.Thread(target=follow, daemon=True).start()


def shows(name, value, since=0, seconds=30): return wait(r"^title %d rev=\d+ .*%s" % (place[name], value), since, seconds)


try:
    print(KIND, sql("SELECT VERSION()").strip(), flush=True)
    good = ["nat", "natt", "relay"] + ([] if MARIA else ["sha", "shat"])
    for n in good: shows(n, '1="Ñandú" 2=12$')
    before = mark(); sql("UPDATE showdb.game SET score = 13 WHERE id = 1")
    for n in good: shows(n, "2=13$", before)
    passed("mysql_native_password%s, with and without TLS, reaches titles and follows an UPDATE" % ("" if MARIA else " and caching_sha2_password"))
    for name, fault in [("bad", "login_refused"), ("need", "login_refused"), ("miss", "sql_42s02"), ("slow", "timeout"), ("wipe", "sql_25006"), ("wide", "table_limit"), ("strip", "tls"), ("lie", "encoding"), ("mute", "login_needs_tls")] + ([] if MARIA else [("cold", "login_needs_tls")]):
        wait("^source %s .*fault=%s" % (name, fault))
    if sql("SELECT COUNT(*) FROM showdb.game").strip() != "2": fail("a SELECT deleted rows")
    passed("refused by name: a wrong password, a login that needs TLS, a missing table, a query over the time limit, a SELECT that writes, too many rows, a server whose TLS offer was removed on the way, and one that asks for a local file")
    if not MARIA: passed("a server that has to see the password gets it over TLS only")
    if strip.count < 1: fail("nobody came to the stripped port")
    if mute.count < 1 or mute.heard: fail("without TLS and plain_login %d calls sent %r" % (mute.count, mute.heard))
    passed("without TLS and without plain_login the server hears nothing at all, no user name and no digest")
    # ---- failures on the wire keep the last good row
    for mode, fault in (("stall", "timeout"), ("cut", "unreachable"), ("number", "encoding"), ("long", "too_large")):
        before = mark(); relay.mode = mode; wait("^source relay .*fault=%s" % fault, before, 45)
        with lock: moved = [l for _, l in events[before:] if l.startswith("title %d " % place["relay"])]
        if moved: fail("%s changed the title: %r" % (mode, moved))
        relay.mode = ""; before = mark(); n = {"stall": 21, "cut": 22, "number": 23, "long": 24}[mode]
        sql("UPDATE showdb.game SET score = %d WHERE id = 1" % n); shows("relay", "2=%d$" % n, before, 60)
    passed("a stall in the middle of a row, a cut, a wrong packet number and an oversized packet keep the last good row, and the source recovers from each")
    # ---- the server goes away
    before = mark(); subprocess.run(["pkill", "-KILL", "-f", "datadir=" + DIR]); wait("^source nat .*fault=unreachable", before); time.sleep(6)
    c = http.client.HTTPConnection("127.0.0.1", PORT, timeout=10); c.request("POST", "/ask", json.dumps({"request_id": "q", "ask": {"Sources": {"start": 0}}})); said = c.getresponse().read().decode(); c.close()
    row = next(r for r in json.loads(said)["reply"]["Sources"]["rows"] if r["id"] == "nat")["detail"]
    if row["failures"] < 2 or row["failures"] > 5 or row["rows"] != 2: fail("no backoff: %r" % row)
    shell('sql_run "$1" "$2" "$3" "$4/leaf.key" "$4/leaf.crt" >/dev/null 2>&1', KIND, DIR, str(DBPORT), SHARED)
    before = mark(); sql("UPDATE showdb.game SET score = 31 WHERE id = 1")
    # The digest of `sha` went with the server; over TLS the password makes a new one.
    for n in ("nat", "natt") + (() if MARIA else ("shat",)): shows(n, "2=31$", before, 60)
    passed("after the server was killed the sources waited longer each time (%d tries in 6 s), and they came back with it" % row["failures"])
    shown = open("/proc/%d/cmdline" % probe.pid).read() + open(RUN + "/probe.out").read() + open(RUN + "/probe.err").read() + open(config).read() + said + subprocess.run(["ps", "-eo", "args"], capture_output=True, text=True).stdout
    if any(v in shown for v in SECRETS.values()): fail("a password was shown")
    passed("no password is in the launch file, ps, the output or an answer")
    if probe.poll() is not None: fail("the probe ended")
    if os.environ.get("FM_SHOW_FLIGHTS"):  # for pkgs/data/adapters_golden_tests.blood
        for i, b in enumerate(relay.flights):
            whole = base64.b64encode(zlib.compress(b, 9)[2:-4]).decode()
            for at in range(0, len(whole), 120): print("FLIGHT", KIND, i, whole[at:at + 120])
finally:
    probe.kill(); probe.wait()
