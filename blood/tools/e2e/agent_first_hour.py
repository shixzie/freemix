"""The agent of agent_first_hour.sh. It knows how to unpack an archive, run a command and speak MCP. All else is read."""
import json, os, queue, re, signal, subprocess, sys, tarfile, threading, time

HOME = os.environ["HOME"]
ARCHIVE = "freemix-linux.tar.xz"


def fail(why):
    print("FAIL " + why, flush=True)
    sys.exit(1)


def ok(what):
    print("PASS " + what, flush=True)


def check(what, good, seen=""):
    if not good:
        fail("%s; seen: %s" % (what, str(seen)[:1800]))
    ok(what)


with tarfile.open(ARCHIVE) as tar:
    guides = [m for m in tar.getnames() if m.endswith("/INSTALL.md")]
    if len(guides) != 1:
        fail("the archive has no INSTALL.md that an agent can find: %s" % guides)
    guide = tar.extractfile(guides[0]).read().decode()
part = re.search(r"^## For agents\n(.*?)(?=^## |\Z)", guide, re.S | re.M)
if not part:
    fail("INSTALL.md has no section for agents")
part = part.group(1)
blocks = re.findall(r"^```(sh|json|js)\n(.*?)^```$", part, re.S | re.M)
kinds = [k for k, _ in blocks]
if kinds != ["sh", "sh", "sh", "json", "js", "js", "sh"]:
    fail("the section has other steps than this agent expects: %s" % kinds)
install, start, key, entry, show, stop, judge = [b for _, b in blocks]
word = re.search(r"until `state` of the recorder is `(\w+)`", part)
if not word:
    fail("the section does not say how to know that the recording is whole")
OFF = word.group(1)

# One shell for all commands of the guide, as an agent's terminal is.
shell = subprocess.Popen(["/bin/sh"], stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
heard = queue.Queue()


def listen():
    for line in shell.stdout:
        heard.put(line)
    heard.put(None)


threading.Thread(target=listen, daemon=True).start()


def run(name, text, seconds=120):
    """The output and the exit code of commands that the guide gives."""
    mark = "--done-%d--" % time.monotonic_ns()
    shell.stdin.write("%s\necho; echo %s $?\n" % (text.rstrip("\n"), mark))
    shell.stdin.flush()
    said, end = [], time.monotonic() + seconds
    while True:
        try:
            line = heard.get(timeout=max(0.1, end - time.monotonic()))
        except queue.Empty:
            fail("%s: no end within %d s; it said: %s" % (name, seconds, "".join(said)[-1500:]))
        if line is None:
            fail("%s: the shell ended; it said: %s" % (name, "".join(said)[-1500:]))
        if line.startswith(mark):
            return "".join(said).strip(), int(line.split()[1])
        said.append(line)


def last_json(text):
    rows = [r for r in text.split("\n") if r.startswith("{")]
    try:
        return json.loads(rows[-1])
    except (IndexError, ValueError):
        return {}


# A machine without FFmpeg first: the answer itself must say what to do.
said, code = run("install", install)
answer = last_json(said)
check("the archive unpacks and installation.check answers", code == 0 and answer.get("ok") is True, said)
check("every warning says what to do", all(c["fix"] for c in answer["checks"] if c["state"] != "ok"), [c for c in answer["checks"] if not c["fix"] and c["state"] != "ok"])
check("the next step is to start a show, with a command that exists", os.access(answer["next"].split(": ", 1)[1].split(" ")[0], os.X_OK), answer["next"])
bare = os.path.join(HOME, "bare")
os.mkdir(bare)
for tool in ("sh", "env"):
    os.symlink("/usr/bin/" + tool, os.path.join(bare, tool))
said, _ = run("without FFmpeg", 'PATH="%s" "$HOME/freemix/bin/freemix-cli" agent call installation.check' % bare)
answer = last_json(said)
check("without FFmpeg the next step is to install it", answer.get("ok") is False and "FFmpeg" in answer.get("next", ""), said)

said, code = run("start", start)
check("the show starts in the background", code == 0, said)
said, code = run("key", key, 60)
answer = last_json(said)
if not answer.get("project"):
    print(open(os.path.join(HOME, "freemix-show.log")).read()[-3000:])
check("the show answers to the agent's key", code == 0 and answer.get("project"), said)
project = answer["project"]
secret, _ = run("the key", 'printf "%s\\n" "$FREEMIX_CONTROL_TOKEN"')
tokens = open(os.path.join(HOME, "freemix-show", "tokens")).read()
check("the key is none of the access tokens", len(secret) >= 32 and secret not in tokens)

servers = json.loads(entry.replace("PROJECT", project).replace("KEY", secret))["mcpServers"]
one = servers["freemix"]
path, _ = run("PATH", 'printf "%s\\n" "$PATH"')
noise = open(os.path.join(HOME, "mcp.err"), "w+")
os.environ["PATH"] = path
mcp = subprocess.Popen([one["command"]] + one["args"], env=dict(one["env"], PATH=path, HOME=HOME), stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=noise)
answers = queue.Queue()


def pump():
    for line in mcp.stdout:
        answers.put(line)
    answers.put(b"")


threading.Thread(target=pump, daemon=True).start()
count = 0


def ask(method, params):
    global count
    count += 1
    mcp.stdin.write(json.dumps({"jsonrpc": "2.0", "id": count, "method": method, "params": params}).encode() + b"\n")
    mcp.stdin.flush()
    try:
        line = answers.get(timeout=40)
    except queue.Empty:
        fail("%s: the MCP server does not answer" % method)
    if not line:
        noise.seek(0)
        fail("%s: the MCP server ended: %s" % (method, noise.read()[-800:]))
    back = json.loads(line)
    if "error" in back:
        fail("%s: %s" % (method, back["error"]))
    return back["result"]


def tool(name, **arguments):
    back = ask("tools/call", {"name": name, "arguments": arguments})
    return back["structuredContent"], back.get("isError", False)


def method(path, args=None):
    """One method, by a program of one line."""
    said, bad = tool("execute", code="return await tools.%s(%s)" % (path, json.dumps(args or {})))
    return said if bad else said["result"], bad


hello = ask("initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "first-hour", "version": "1"}})
mcp.stdin.write(b'{"jsonrpc":"2.0","method":"notifications/initialized"}\n')
mcp.stdin.flush()
tools = {t["name"] for t in ask("tools/list", {})["tools"]}
check("an MCP client connects with the entry of the guide", hello["serverInfo"]["name"] == "freemix" and all("`%s`" % t in part for t in tools), tools)

# The words of the work, not the names of methods.
for words, wanted in (("start recording", "recorders.set"), ("go live", "switcher.cut"), ("list the inputs", "inputs.list"), ("is the recorder running", "outputs.get"), ("put a camera on preview", "switcher.preview")):
    found, bad = tool("search", query=words)
    names = [i["path"] for i in found.get("items", [])]
    check("search: '%s' leads to %s" % (words, wanted), not bad and wanted in names, names)

before, _ = method("show.get")
done, bad = tool("execute", code=show)
check("the first program of the guide runs", not bad and len(done["completed"]) >= 2 and done["result"]["onAir"], done)
time.sleep(4)
state, _ = method("outputs.get")
check("the recorder says that it records", state["recorders"][0]["requested"] is True and state["recorders"][0]["state"] == "recording", state)
after, _ = method("show.get")
check("another input is on Program", after["program"] and after["program"] != before["program"], (before["program"], after["program"]))
again, bad = tool("execute", code=show.replace("const show = await tools.show.get({});", "const show = { project: %s, log: %s, revision: %s, desiredProgram: %s, desiredPreview: %s };" % tuple(json.dumps(before[k]) for k in ("project", "log", "revision", "desiredProgram", "desiredPreview"))))
check("the same program sent twice changes nothing twice", not bad and again["result"] == done["result"], again)
refused, bad = method("inputs.rename", {"input": after["program"], "name": "X", "project": project, "log": after["log"], "revision": after["revision"], "retryKey": "no"})
check("work without its grant is refused, and the answer names the grant", bad and refused["code"] == "grant_required" and "edit" in json.dumps(refused), refused)
done, bad = tool("execute", code=stop)
check("the second program ends the recording", not bad and len(done["completed"]) == 1, done)
end = time.monotonic() + 20
while True:
    state, _ = method("outputs.get")
    if state["recorders"][0]["requested"] is False and state["recorders"][0]["state"] == OFF:
        break
    if time.monotonic() > end:
        fail("outputs.get never says that the recorder has stopped: %s" % state["recorders"][0])
    time.sleep(0.3)
said, code = run("judge", judge)
check("the recording has the seconds of the show", code == 0 and 3 <= float(said.split()[-1]) <= 15, said)

# The table of grants, against what the program knows.
known, at = {}, 0
while True:
    page, code = run("search", "freemix-cli agent search --all --schema --limit 20 --offset %d" % at)
    page = json.loads(page)
    for item in page["items"]:
        known.setdefault(item["schema"]["grant"], set()).add(item["schema"]["role"].lower())
    if not page["next"]:
        break
    at = page["next"]["offset"]
table = dict(re.findall(r"^\| [^|]+ \| (none|`[^`]+`) \| (\w+) \|$", part, re.M))
named = {("inspect" if g == "none" else g.strip("`").split(":")[0]): role for g, role in table.items()}
check("the table names every grant and no other", set(known) == set(named), (sorted(known), sorted(named)))
wrong = [g for g, roles in known.items() if named[g] != "admin" and "admin" in roles]
check("the table names a token that is enough for each grant", not wrong, wrong)

mcp.stdin.close()
check("the MCP server ends with its client", mcp.wait(timeout=20) == 0)
pid = subprocess.run(["pgrep", "-u", str(os.getuid()), "-x", "freemixd"], capture_output=True, text=True).stdout.split()
os.kill(int(pid[0]), signal.SIGTERM)
end = time.monotonic() + 30
while os.path.exists("/proc/%s/exe" % pid[0]) and "zombie" not in open("/proc/%s/status" % pid[0]).read():
    if time.monotonic() > end:
        fail("the show does not end")
    time.sleep(0.2)
log = open(os.path.join(HOME, "freemix-show.log")).read()
check("the show ends and is saved", "graceful shutdown complete" in log, log[-1500:])
kept = [v for v in re.findall(r"=(\w{32,})", tokens)] + [secret]
check("no token and no key is in a log", not any(k in log or k in open(os.path.join(HOME, "mcp.err")).read() for k in kept))
