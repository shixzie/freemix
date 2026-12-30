"""The runs behind vmix_clients.sh. Usage: vmix_clients.py REF RUNS."""
import html, json, os, re, secrets, socket, subprocess, sys, threading, time, urllib.error, urllib.parse, urllib.request

sys.path.insert(0, "tools/e2e")
import vmix_client as vmix
from vmix_client import check

BIN, WORK, REF, RUNS = os.environ["FM_BIN"], os.environ["FM_WORK"], sys.argv[1], int(sys.argv[2])
OPERATOR, VIEWER, ADMIN = (secrets.token_hex(32) for _ in range(3))
BLUE, NEWS = "Title 0- The Classic Blue.gtzip", "NewsHD.xaml"
WEB, VB = (f"https://www.vmix.com/help29/{name}.html" for name in ("WebScripting", "VBNetScripting"))


def passed(text):
    print("PASS " + text, flush=True)


def until(what, test, seconds=15):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = test()
        if got:
            return got
        time.sleep(0.02)
    check(False, what, test())


def ports(count):
    held = [socket.create_server(("127.0.0.1", 0)) for _ in range(count)]
    out = [one.getsockname()[1] for one in held]
    for one in held:
        one.close()
    return out


def examples(name):
    """The examples of a help page: each is a box of its own, one line to a paragraph."""
    found, box = [], []
    for line in open(f"{REF}/pages/{name}.html", encoding="utf-8").read().splitlines() + [""]:
        row = re.fullmatch(r' {3}<p class="rvps2">(.*)</p>', line)
        if row:
            box.append(html.unescape(re.sub("<[^>]+>", "", row[1])).replace("\u00a0", " "))
        elif box:
            found.append(box)
            box = []
    return found


class Daemon:
    def __init__(self, name):
        self.dir = f"{WORK}/{name}"
        os.makedirs(self.dir + "/home")
        self.http, self.control, self.tcp, self.web = ports(4)
        vmix.HTTP, vmix.TCP = self.web, self.tcp
        self.bundle = self.dir + "/show.freemix"
        subprocess.run([BIN + "/freemix-cli", "new", self.bundle], check=True, stdout=subprocess.DEVNULL)
        path = self.bundle + "/project.json"
        whole = json.load(open(path))
        next(row for row in whole["project"]["inputs"] if row["id"]["value"] == 2)["name"] = "Camera1"
        json.dump(whole, open(path, "w"))
        env = dict(os.environ, HOME=self.dir + "/home", FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, FREEMIX_ADMIN_TOKEN=ADMIN)
        self.log = open(self.dir + "/log", "w+")
        at = lambda port: f"127.0.0.1:{port}"
        self.p = subprocess.Popen([BIN + "/freemixd", "serve", self.bundle, "--sim", "--port", str(self.http), "--control-listen", at(self.control), "--vmix-listen", at(self.tcp),
                                   "--vmix-http-listen", at(self.web), "--vmix-tcp-role", "operator+graphics"], stdin=subprocess.DEVNULL, stdout=self.log, stderr=self.log, env=env)
        until("the daemon starts", self.up, 60)
        self.keys = 0
        for title, name, fields in ((11, BLUE, ("Headline", "Description")), (12, NEWS, ("Headline", "Description")), (13, "MyTitle", ("TitleField", "Second"))):
            self.edit("designs.create", title=str(title), name=name, preset="lower_third", width=1280, height=720)
            for number, field in enumerate(fields, 1):
                self.edit("designs.putField", title=str(title), field=str(number), name=field, exposed=True, text="-")

    def up(self):
        check(self.p.poll() is None, "the daemon runs", open(self.log.name).read()[-1500:])
        try:
            return vmix.http("", VIEWER)[0] == 200
        except OSError:
            return False

    def agent(self, method, values, *more):
        done = subprocess.run([BIN + "/freemix-cli", "agent", "call", method, json.dumps(values), "--control", f"127.0.0.1:{self.control}", *more], stdin=subprocess.DEVNULL,
                              capture_output=True, text=True, timeout=30, env=dict(os.environ, HOME=self.dir + "/home", FREEMIX_CONTROL_TOKEN=ADMIN))
        check(done.returncode == 0, method, done.stdout[-600:], done.stderr[-600:])
        return json.loads(done.stdout)

    def edit(self, method, **values):
        now = self.agent("show.get", {})
        self.keys += 1
        self.agent(method, dict(values, project=now["project"], log=now["log"], revision=now["revision"], retryKey=f"clients-{self.keys}"),
                   "--project", now["project"], "--grant", "edit")

    def stop(self):
        self.p.terminate()
        check(self.p.wait(40) == 0, "the daemon ends", open(self.log.name).read()[-1500:])


class Watch(threading.Thread):
    """Notes each change of what the examples touch, with its time."""

    def __init__(self):
        super().__init__(daemon=True)
        self.seen, self.off = [], False
        self.start()

    @staticmethod
    def now():
        root = vmix.state(OPERATOR)
        title = lambda number: next((i.get("title") for i in root.iter("input") if i.get("number") == number), None)
        text = lambda name, field: next((t.text for i in root.iter("input") if i.get("title") == name for t in i.iter("text") if t.get("name") == field), None)
        return {"active": title(root.findtext("active")), "preview": title(root.findtext("preview")), "overlays": [title(o.text) for o in root.findall("overlays/overlay")],
                "headline": text(BLUE, "Headline.Text"), "description": text(BLUE, "Description.Text")}

    def run(self):
        while not self.off:
            now, at = self.now(), time.monotonic()
            if not self.seen or self.seen[-1][0] != now:
                self.seen.append((now, at))
            time.sleep(0.02)

    def end(self):
        time.sleep(0.2)
        self.off = True
        self.join()
        return self.seen


class Proxy:
    """Real vMix has one login that may do everything. FreeMix gives each HTTP token one role, and no role
    both cuts and edits, so for the scripts each request goes through the TCP listener, whose launch grants
    both. The query arrives there byte for byte, as vMix says of its TCP API: it `exactly matches`."""

    def __init__(self):
        import http.server
        outer = self
        self.asked = []

        class Handler(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                query = self.path.partition("?")[2]
                if not query:
                    status, body = vmix.http("", OPERATOR)
                else:
                    outer.asked.append(query)
                    name, _, rest = query.removeprefix("Function=").partition("&")
                    line = vmix.Line()
                    line.say(f"FUNCTION {name} {rest}".rstrip())
                    got = line.line().decode().strip()
                    line.sock.close()
                    status, body = (200 if got.startswith("FUNCTION OK") else 500), got.encode()
                self.send_response(status)
                self.send_header("Content-Length", str(len(body)))
                self.end_headers()
                self.wfile.write(body)

            def log_message(self, *_):
                pass
        self.server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()
        self.url = f"http://127.0.0.1:{self.server.server_port}/api/"


def web_script(proxy, lines):
    """`The syntax for each line is the same as the query string`, and Sleep waits."""
    for line in lines:
        wait = re.fullmatch(r"Sleep (\d+)", line)
        if wait:
            time.sleep(int(wait[1]) / 1000)
            continue
        try:
            urllib.request.urlopen(proxy.url + "?" + urllib.parse.quote(line, safe="=&%+"), timeout=10).read()
        except urllib.error.HTTPError as error:
            check(False, "a line of a web script", line, error.read())


def build_scripts(boxes):
    """One program with every VB example in a Sub of its own, its text unchanged."""
    where = f"{REF}/scripts"
    os.makedirs(where, exist_ok=True)
    listed = "\n".join(f'        into("{n}") = AddressOf Script{n}' for n in range(len(boxes)))
    subs = "\n\n".join(f"    Public Sub Script{n}()\n" + "\n".join(box) + "\n    End Sub" for n, box in enumerate(boxes))
    with open(where + "/Scripts.vb", "w") as f:
        f.write(f"Public Module Scripts\n    Public Sub Scripts_List(into As System.Collections.Generic.Dictionary(Of String, System.Action))\n{listed}\n    End Sub\n\n{subs}\nEnd Module\n")
    with open(where + "/Shim.vb", "w") as f:
        f.write(open("tools/e2e/vmix_script_shim.vb").read())
    with open(where + "/scripts.vbproj", "w") as f:
        f.write('<Project Sdk="Microsoft.NET.Sdk"><PropertyGroup><OutputType>Exe</OutputType><TargetFramework>net10.0</TargetFramework><RootNamespace></RootNamespace>'
                "<StartupObject>Around</StartupObject><OptionStrict>Off</OptionStrict><OptionInfer>On</OptionInfer></PropertyGroup><ItemGroup><Import Include=\"System\" /></ItemGroup></Project>")
    done = subprocess.run([f"{REF}/dotnet/dotnet", "build", "-c", "Release", "-o", where + "/out", where + "/scripts.vbproj"], capture_output=True, text=True, timeout=300)
    check(done.returncode == 0, "the VB examples compile", done.stdout[-1800:])
    return where + "/out/scripts.dll"


def changes(seen, key, at=None):
    out = []
    for state, moment in seen:
        value = state[key] if at is None else state[key][at]
        if not out or out[-1][0] != value:
            out.append((value, moment))
    return out


def shown_for(seen, name, seconds, what):
    rows = changes(seen, "overlays", 0)
    check([row[0] for row in rows] == [None, name, None], what + ": overlay 1", rows)
    held = rows[2][1] - rows[1][1]
    check(seconds - 0.2 < held < seconds + 1.5, what + ": how long", held)


def scripts(daemon, proxy, program, web, vb):
    def reset():
        for call in ("OverlayInputAllOff", "ActiveInput&Input=1", "PreviewInput&Input=3", f"SetText&Input={BLUE}&SelectedName=Headline.Text&Value=-", f"SetText&Input={BLUE}&SelectedName=Description.Text&Value=-"):
            web_script(proxy, ["Function=" + call])
        for n in range(1, 9):
            until("the overlays are free", lambda: Watch.now()["overlays"] == [None] * 8)
        del proxy.asked[:]

    def through(kind, n):
        watch = Watch()
        time.sleep(0.1)
        if kind == "web":
            web_script(proxy, web[n])
        else:
            done = subprocess.run([f"{REF}/dotnet/dotnet", program, str(n)], capture_output=True, text=True, timeout=60, env=dict(os.environ, VMIX_URL=proxy.url, VMIX_TOKEN="any"))
            check(done.returncode == 0, "a VB example", vb[n], done.stderr[-800:])
            said = re.findall(r'Console\.WriteLine\("(.*)"\)', "\n".join(vb[n]))
            check(done.stdout.splitlines() == said, "what it writes", done.stdout)
        time.sleep(1.2)
        seen = watch.end()
        return seen, seen[0][0], seen[-1][0]

    reset()
    shown_for(through("web", 0)[0], BLUE, 2, "web script 1")
    reset()
    _, before, after = through("web", 1)
    check(before["active"] != "Camera1" and after["active"] == "Camera1", "web script 2 fades to Camera1", before, after)
    reset()
    seen, _, after = through("web", 2)
    shown_for(seen, BLUE, 4, "web script 3")
    check(after["description"] == "Hello World", "web script 3 sets its text", after)
    reset()
    _, _, after = through("web", 3)
    check((after["active"], after["description"]) == (BLUE, "Hello World"), "web script 4 slides and sets", after)
    for n in (0, 1):
        reset()
        _, before, after = through("vb", n)
        check((before["headline"], after["headline"]) == ("-", "Hello World!"), f"VB script {n + 1} sets the headline", before, after)
    reset()
    _, before, after = through("vb", 2)
    check(after["active"] == before["preview"], "VB script 3 cuts to Preview", before, after)
    reset()
    _, _, after = through("vb", 3)
    check(after["overlays"][0] == NEWS, "VB script 4 brings in an overlay", after)
    del proxy.asked[:]
    web_script(proxy, ["Function=OverlayInput5In&Input=Camera1"])
    _, before, after = through("vb", 4)
    check(before["overlays"].count(None) == 6 and after["overlays"] == [None] * 8, "VB script 5 turns all eight off", before, after)
    reset()
    shown_for(through("vb", 5)[0], NEWS, 5, "VB script 6")
    reset()
    _, before, after = through("vb", 6)
    check(proxy.asked == ["Function=CubeZoom&Value=1000"] and after["active"] == before["preview"], "VB script 7 goes to Preview with a cube", proxy.asked, before, after)
    passed(f"vMix's own examples, word for word: {len(web)} web scripts of {WEB} and {len(vb)} VB scripts of {VB}, each with the effect that the page tells")


def poller(daemon):
    """As it is. An operator's token may not edit, so SetText and nothing else has to be refused."""
    done = subprocess.run([sys.executable, "-I", "tools/e2e/vmix_http_poller.py", "--url", f"http://127.0.0.1:{daemon.web}", "--header", f"Authorization: Bearer {OPERATOR}", "--json", "selftest"],
                          capture_output=True, text=True, timeout=120)
    check(done.returncode == 1, "the poller's exit", done.returncode, done.stdout[-1500:], done.stderr[-500:])
    result = json.loads(done.stdout)
    steps = {row["step"]: row for row in result["steps"]}
    other = [row for row in result["steps"] if row["result"] != "PASS"]
    check(len(steps) == 15 and [row["step"] for row in other] == ["SetText"] and "forbidden: caller role is not authorized" in other[0]["reason"] and not result["findings"],
          "the poller's own test", other, result["findings"])
    again = subprocess.run([sys.executable, "-I", "tools/e2e/vmix_http_poller.py", "--url", f"http://127.0.0.1:{daemon.web}", "--header", f"Authorization: Bearer {OPERATOR}", "--json", "--seconds", "3"],
                           capture_output=True, text=True, timeout=60)
    check(again.returncode == 0, "the poller polls", again.stdout[-900:], again.stderr[-500:])
    told = json.loads(again.stdout.splitlines()[-1])
    check(told["event"] == "summary" and told["polls"] >= 28 and not any(told[key] for key in ("failed", "refused", "missed", "errors", "warnings")), "its polls", told, [line for line in again.stdout.splitlines() if "arning" in line][:3])
    passed(f"the HTTP poller, unchanged: 14 of its 15 steps with an operator's token, and SetText is refused to that role; {told['polls']} polls every 100 ms, "
           f"median {told['ms']['median']} ms, and nothing in the document departs from vMix's documentation")


def main():
    library, pages = os.path.exists(REF + "/library"), os.path.exists(REF + "/pages/VBNetScripting.html")
    if pages:
        web, vb = examples("WebScripting"), examples("VBNetScripting")
        check((len(web), len(vb)) == (4, 7), "the examples of vMix's pages", web, vb)
        program = build_scripts(vb)
    for number in range(1, RUNS + 1):
        print(f"--- run {number}", flush=True)
        daemon = Daemon(f"run{number}")
        try:
            poller(daemon)
            if library:
                done = subprocess.run(["node", REF + "/library/run.cjs", str(daemon.tcp)], capture_output=True, text=True, timeout=60)
                print(done.stdout.strip()[-1500:], done.stderr[-800:], flush=True)
                check(done.returncode == 0, "node-vmix")
            if pages:
                scripts(daemon, Proxy(), program, web, vb)
            daemon.stop()
        finally:
            if daemon.p.poll() is None:
                daemon.p.kill()
    done = ["the poller"] + ["node-vmix"] * library + ["vMix's examples"] * pages
    print(f"PASS {'vmix_clients' if len(done) == 3 else ' and '.join(done) + ' alone'}: {RUNS} runs in a row", flush=True)


main()
