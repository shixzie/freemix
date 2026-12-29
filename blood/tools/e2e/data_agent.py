"""One run of data_agent.sh."""
import json, os, stat, subprocess, time
import web_daemon
from web_cdp import BIN, WORK, Failed

SECRET = "agent-feed-secret-0123456789"
DESK, KEPT = WORK + "/desk", WORK + "/added/added.json"


LATE = "team,points,start\nPuma,%s,2026-12-28T23:30:00Z\n"
# The rules of `late`: a number with decimals and separators, and a time moved to another offset, over midnight.
RULES = """[{ field: "1", column: "start", kind: "text", fallback: "TBC", rule: { date: { pattern: "%d.%m.%Y %H:%M", utc_offset: "+01:00" } } },
 { field: "2", column: "points", kind: "text", fallback: "TBC", rule: { format: { decimals: 2, thousands: ".", point: "," } } }]"""
STARTS, POINTS = "29.12.2026 00:30", "1.234,57"


def passed(what): print("PASS " + what, flush=True)


class Show(web_daemon.Daemon):
    more_env = {"FREEMIXD_FEED_KEY": SECRET}
    fresh = False

    def make_title(self):
        for number in ("5", "6") if self.fresh else ():
            self.agent("designs.create", {"title": number, "name": "Title " + number, "preset": "lower_third", "width": 1920, "height": 1080}, "edit")


class Agent:
    """One MCP session with a client that knows nothing of FreeMix."""

    def __init__(self, show, *grants, key="admin"):
        now = show.agent("show.get", {})
        self.project, self.log, self.serial, self.count = now["project"], now["log"], 0, time.time_ns()
        words = [BIN + "/freemix-cli", "mcp", "--control", "127.0.0.1:%d" % show.control]
        if grants: words += ["--project", self.project, "--grant", ",".join(grants)]
        self.child = subprocess.Popen(words, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL, env=show.env(FREEMIX_CONTROL_TOKEN=show.keys[key]))
        self.ask("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "e2e", "version": "1"}})
        self.child.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n'); self.child.stdin.flush()

    def ask(self, method, params):
        self.serial += 1
        self.child.stdin.write(json.dumps({"jsonrpc": "2.0", "id": self.serial, "method": method, "params": params}).encode() + b"\n"); self.child.stdin.flush()
        while True:
            line = self.child.stdout.readline()
            if not line: raise Failed("the MCP server ended")
            got = json.loads(line)
            if got.get("id") == self.serial:
                if "result" not in got: raise Failed("%s: %r" % (method, got))
                return got["result"]

    def tool(self, name, args):
        got = self.ask("tools/call", {"name": name, "arguments": args})
        return not got.get("isError"), got["structuredContent"]

    def one(self, method, args):
        good, got = self.tool("execute", {"code": "return await tools.%s(%s)" % (method, json.dumps(args))})
        return good, got["result"] if good else got

    def call(self, method, args=None, change=False, refused=None):
        args = dict(args or {})
        if change:
            self.count += 1
            args.update(project=self.project, log=self.log, retryKey="feed.%d" % self.count)
        good, got = self.one(method, args)
        if refused:
            if good or got.get("reason") != refused or not got.get("hint"): raise Failed("%s was answered %r, not %s with a hint" % (method, got, refused))
        elif not good: raise Failed("%s: %r" % (method, got))
        return got

    def until(self, what, method, args, test, seconds=20):
        end = time.monotonic() + seconds
        while not test(got := self.call(method, args)):
            if time.monotonic() > end: raise Failed("never: %s; last %r" % (what, got))
            time.sleep(0.1)
        return got

    def words(self, number):
        rows = self.call("titles.get", {"title": str(number)})["fields"]
        return tuple(str(f.get("text", f.get("value"))) for f in sorted(rows, key=lambda f: int(f["field"]))[:2])

    def shows(self, number, words):
        end = time.monotonic() + 20
        while (seen := self.words(number)) != words:
            if time.monotonic() > end: raise Failed("title %s shows %r, not %r: %r" % (number, seen, words, self.call("feeds.mappings")))
            time.sleep(0.1)

    def target(self, name):
        # A mapping shows its detail once the source has been read and the binding stands.
        page = self.until("the detail of " + name, "data.mappings", {}, lambda p: all(r["detail"] for r in p["mappings"] if r["mapping"] == name))
        row = next(r for r in page["mappings"] if r["mapping"] == name)
        return row, dict(mapping=name, run=page["run"], input=row["input"], generation=row["detail"]["generation"], serial=row["detail"]["serial"])

    def close(self): self.child.stdin.close(); self.child.wait(20)


def put(name, text):
    with open(DESK + "/." + name, "w") as f: f.write(text)
    os.rename(DESK + "/." + name, DESK + "/" + name)


def run():
    Show.fresh = True
    Show("show", media=("--native-media",)).stop()
    Show.fresh = False
    os.makedirs(DESK); os.makedirs(os.path.dirname(KEPT), mode=0o700)
    put("scores.csv", "team,points\nÁguilas,3\nLynx,5\n"); put("late.csv", LATE % "1234.565")
    with open(WORK + "/outside.csv", "w") as f: f.write("team,points\nSecret,1\n")
    os.symlink(WORK + "/outside.csv", DESK + "/link.csv")
    feeds = WORK + "/feeds.json"
    with open(feeds, "w") as f: json.dump({"version": 1, "additions": {"folders": [{"name": "desk", "path": DESK}], "hosts": ["data.example.com"],
        "secrets": [{"name": "key", "secret_env": "FREEMIXD_FEED_KEY", "host": "data.example.com"}], "file": KEPT}}, f)
    os.chmod(feeds, 0o600)
    media = ("--native-media", "--data-feeds", feeds)
    show = Show("show", media=media)
    try:
        a = Agent(show, "edit", "graphics-read")
        for words, wanted in (("csv spreadsheet", "data.test"), ("feed last fault", "data.sources"), ("hold title data", "data.hold")):
            good, got = a.tool("search", {"query": words, "limit": 20})
            if not good or wanted not in [i["path"] for i in got["items"]]: raise Failed("search %r does not find %s: %r" % (words, wanted, got))
        grants = a.call("data.grants")
        if (grants["folders"], grants["hosts"], grants["secrets"], grants["saved"]) != (["desk"], ["data.example.com"], ["key"], True): raise Failed("grants: %r" % grants)
        run = grants["run"]
        source = {"source": "scores", "format": "csv", "folder": "desk", "path": "scores.csv", "interval_ms": 1000}
        tried = a.until("the test", "data.test", source, lambda t: t["ready"])
        if tried["columns"] != ["team", "points"] or tried["rows"] != "2" or tried["sample"][0] != ["Águilas", "3"] or tried["fault"]: raise Failed("test: %r" % tried)
        if a.call("data.sources")["total"]: raise Failed("a test added a source")
        faults = {}
        for name, path, form in (("none", "none.csv", "csv"), ("link", "link.csv", "csv"), ("book", "scores.csv", "xlsx")):
            time.sleep(1.1)
            got = a.until("the test of " + path, "data.test", dict(source, source=name, path=path, format=form), lambda t: t["ready"])
            if not got["fault"] or not got["hint"] or got["sample"]: raise Failed("%s: %r" % (path, got))
            faults[name] = got["fault"]
        if faults["none"] != "not_found" or faults["link"] != "denied" or faults["book"] != "parse": raise Failed("faults: %r" % faults)
        passed("MCP: search finds the methods; a test shows columns and rows and adds nothing; a missing file, a link out of the folder and a wrong format each say so with a hint")

        for args, why in ((dict(source, folder="home"), "not_allowed"), (dict(source, path="../outside.csv"), "bad_source"),
                          ({"source": "web", "format": "json", "url": "https://127.0.0.1:%d/api/status" % show.port}, "not_allowed"),
                          ({"source": "web", "format": "json", "url": "https://169.254.169.254/latest/meta-data"}, "not_allowed"),
                          ({"source": "web", "format": "json", "url": "https://other.example.com/", "secret": "key"}, "not_allowed")):
            a.call("data.test", args, refused=why); a.call("data.add", dict(args, run=run), change=True, refused=why)
        a.call("data.add", dict(source, run=run), change=True)
        bind = {"mapping": "lower", "source": "scores", "input": "5", "run": run, "row": 0, "fields": [{"field": "1", "column": "team", "kind": "text"}, {"field": "2", "column": "points", "kind": "text"}]}
        a.call("data.map", dict(bind, fields=[{"field": "99", "column": "team", "kind": "text"}]), change=True, refused="bad_mapping")
        a.call("data.map", dict(bind, fields=[{"field": "2", "column": "points", "kind": "text", "rule": {"format": {"decimals": 7}}}]), change=True, refused="bad_mapping")
        a.call("data.map", bind, change=True); a.shows(5, ("Águilas", "3"))
        a.call("data.map", dict(bind, mapping="second"), change=True, refused="input_taken")
        look = a.until("the preview", "data.preview", {"mapping": "lower", "row": 1}, lambda p: p["ready"])
        if look["fields"][0]["value"] != "Lynx" or a.words(5) != ("Águilas", "3"): raise Failed("preview: %r" % look)
        passed("MCP: an added source fills a title, a row is previewed without touching it, and every place that is not granted is refused with a word and a hint")

        _, target = a.target("lower"); a.call("data.hold", target, change=True)
        put("scores.csv", "team,points\nCóndores,9\nLynx,5\n"); time.sleep(3)
        row, target = a.target("lower")
        if a.words(5) != ("Águilas", "3") or row["state"] != "held" or not row["held"]: raise Failed("held: %r %r" % (a.words(5), row))
        a.call("data.resume", dict(target, title_revision="1" if row["detail"]["title_revision"] != "1" else "2"), change=True, refused="title_moved")
        a.call("data.resume", dict(target, title_revision=row["detail"]["title_revision"]), change=True); a.shows(5, ("Cóndores", "9"))
        os.remove(DESK + "/scores.csv")
        bad = a.until("the fault", "data.sources", {}, lambda p: p["sources"][0]["detail"]["fault"])["sources"][0]["detail"]
        if bad["fault"] != "not_found" or not bad["hint"] or a.words(5) != ("Cóndores", "9"): raise Failed("fault: %r" % bad)
        put("scores.csv", "team,points\nCóndores,9\nLynx,5\n")
        a.until("the end of the fault", "data.sources", {}, lambda p: not p["sources"][0]["detail"]["fault"])
        passed("MCP: hold keeps the title while the file changes, resume lets it go on, and the last fault is read with its hint while the title keeps its words")

        code = """const g = await tools.data.grants({});
const t = await tools.data.test({ source: "late", format: "csv", folder: "desk", path: "late.csv", interval_ms: 1000 });
return { run: g.run, ready: t.ready, rows: t.rows };"""
        def coded():
            good, got = a.tool("execute", {"code": code})
            if not good: raise Failed("Code Mode: %r" % got)
            return got["result"]
        end = time.monotonic() + 20
        while not (seen := coded())["ready"]:
            if time.monotonic() > end: raise Failed("Code Mode test: %r" % seen)
        if seen["rows"] != "1": raise Failed("Code Mode test: %r" % seen)
        good, got = a.tool("execute", {"code": """const now = await tools.show.get({});
const g = await tools.data.grants({});
await tools.data.add({ project: now.project, log: now.log, retryKey: "late.add.%d", run: g.run, source: "late", format: "csv", folder: "desk", path: "late.csv", interval_ms: 1000 });
await tools.data.map({ project: now.project, log: now.log, retryKey: "late.map.%d", run: g.run, mapping: "late", source: "late", input: "6", key_column: "team", value: "Puma", fields: %s });
return (await tools.data.grants({})).mappings;""" % (a.count, a.count, RULES)})
        if not good or got["result"] != ["lower", "late"]: raise Failed("Code Mode: %r" % got)
        a.shows(6, (STARTS, POINTS))
        passed("Code Mode: two programs test, add and map a second source, which follows its row by key and writes a number and a date by their rules")

        a.until("the file of additions", "data.grants", {}, lambda g: g["saved"]); a.close()
        if stat.S_IMODE(os.stat(KEPT).st_mode) != 0o600 or SECRET in open(KEPT).read(): raise Failed("the file of additions")
        b = Agent(show, key="operator")
        good, got = b.one("data.test", source); b.close()
        if good or got["code"] not in ("permission_denied", "grant_required"): raise Failed("an operator tests a source: %r" % got)
        show.stop(); put("scores.csv", "team,points\nTigres,4\n"); show.start()
        a = Agent(show, "edit", "graphics-read"); a.shows(5, ("Tigres", "4")); a.shows(6, (STARTS, POINTS))
        put("late.csv", LATE % "n/a"); a.shows(6, (STARTS, "TBC"))
        run = a.call("data.grants")["run"]
        a.call("data.remove", {"run": run, "kind": "source", "name": "late"}, change=True, refused="in_use")
        for kind, name in (("mapping", "late"), ("source", "late"), ("mapping", "lower"), ("source", "scores")): a.call("data.remove", {"run": run, "kind": kind, "name": name}, change=True)
        put("scores.csv", "team,points\nNobody,0\n"); time.sleep(2.5)
        if a.words(5) != ("Tigres", "4") or a.call("feeds.mappings")["total"]: raise Failed("after removing: %r" % (a.words(5),))
        a.until("the file of additions", "data.grants", {}, lambda g: g["saved"]); a.close()
        kept = json.load(open(KEPT))
        if kept["sources"] or kept["mappings"]: raise Failed("the file still has %r" % kept)
        passed("restart: both sources and mappings come back from the owner's file with their rules, and what is no number gives the fallback; an operator's key tests nothing; what is removed is gone from the file and writes no more")
        if SECRET in open(show.log.name, errors="replace").read(): raise Failed("a secret is in the log")
    except Failed:
        print(open(show.log.name).read()[-1500:]); raise
    finally: show.stop()


try: run()
except Failed as why:
    print("FAIL %s" % why); raise SystemExit(1)
