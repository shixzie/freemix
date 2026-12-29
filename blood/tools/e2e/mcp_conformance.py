"""An independent MCP client that checks `freemix-cli mcp` against the protocol.

It shares no code with the server or with mcp_client.py. Each check starts from
what the specification says, for 2026-07-28 and for the older 2025-11-25.

usage: mcp_conformance.py CLI HOST:PORT offline|live
"""
import base64
import json
import os
import re
import select
import struct
import subprocess
import sys
import time

CLI, CONTROL, PHASE = sys.argv[1:]
TOKEN = os.environ["FREEMIX_CONTROL_TOKEN"]
# Editing needs more than the operator's role.
EDITOR = os.environ.get("FM_EDITOR_TOKEN", TOKEN)
MODERN = "2026-07-28"
SECRET = "typed-marker-7f3a"
VERSION = "io.modelcontextprotocol/protocolVersion"
CAPS = "io.modelcontextprotocol/clientCapabilities"
META = {VERSION: MODERN, CAPS: {}}
count = 0


def check(name, good, detail=None):
    global count
    if not good:
        text = json.dumps(detail, default=repr)[:1500].replace(TOKEN, "[token]").replace(EDITOR, "[token]")
        print("FAIL conformance %s: %s: %s" % (PHASE, name, text), file=sys.stderr)
        sys.exit(1)
    count += 1


class Server:
    def __init__(self, *more, token=TOKEN):
        self.proc = subprocess.Popen([CLI, "mcp", "--control", CONTROL, *more], stdin=subprocess.PIPE,
                                     stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                                     env=dict(os.environ, FREEMIX_CONTROL_TOKEN=token))
        self.token = token
        self.rest = b""
        self.seen = b""

    def raw(self, data):
        self.proc.stdin.write(data)
        self.proc.stdin.flush()

    def line(self, wait=20.0):
        """The next message, or None after `wait` seconds of silence."""
        end = time.monotonic() + wait
        while b"\n" not in self.rest:
            left = end - time.monotonic()
            if left <= 0 or not select.select([self.proc.stdout], [], [], left)[0]:
                return None
            chunk = os.read(self.proc.stdout.fileno(), 65536)
            if not chunk:
                check("the server stays open", False, self.rest)
            self.rest += chunk
            self.seen += chunk
        one, self.rest = self.rest.split(b"\n", 1)
        message = json.loads(one.decode("utf-8"))
        check("messages are JSON-RPC 2.0 objects", isinstance(message, dict) and message.get("jsonrpc") == "2.0", message)
        return message

    def notify(self, method, params=None):
        body = {"jsonrpc": "2.0", "method": method}
        if params is not None:
            body["params"] = params
        self.raw(json.dumps(body).encode() + b"\n")

    def post(self, ident, method, params=None):
        body = {"jsonrpc": "2.0", "id": ident, "method": method}
        if params is not None:
            body["params"] = params
        self.raw(json.dumps(body).encode() + b"\n")

    def ask(self, ident, method, params=None):
        self.post(ident, method, params)
        answer = self.line()
        check("an answer has the id of its request", answer is not None and answer.get("id") == ident
              and ("result" in answer) != ("error" in answer), answer)
        return answer

    def modern(self, ident, method, params=None, meta=None):
        return self.ask(ident, method, dict(params or {}, _meta=dict(META, **(meta or {}))))

    def tool(self, ident, name, arguments, meta=None):
        result = self.modern(ident, "tools/call", {"name": name, "arguments": arguments}, meta)["result"]
        check("a tool result has text, structure and isError", isinstance(result.get("isError"), bool)
              and result["content"][0]["type"] == "text"
              and json.loads(result["content"][0]["text"]) == result["structuredContent"], result)
        return result

    def call(self, ident, method, args=None):
        """One method by a program of one line; its own answer stands in place of the program's."""
        got = self.tool(ident, "execute", {"code": "return await tools.%s(%s)" % (method, json.dumps(args or {}))})
        if not got["isError"]:
            got["structuredContent"] = got["structuredContent"]["result"]
        return got

    def close(self, code=0):
        self.proc.stdin.close()
        got = self.proc.wait(20)
        noise = self.proc.stderr.read()
        self.seen += self.proc.stdout.read()
        check("closing stdin ends the server", got == code, got)
        check("no output holds the access token", self.token.encode() not in self.seen + noise)
        return noise


def code(answer):
    return answer.get("error", {}).get("code")


def valid(schema, value, at="args"):
    """A small JSON Schema checker for the keywords the catalogue uses. Returns what is wrong, or None."""
    import re
    kinds = {"object": dict, "array": list, "string": str, "boolean": bool}
    kind = schema.get("type")
    if isinstance(kind, list):
        if value is None:
            return None if "null" in kind else at + " may not be null"
        kind = [k for k in kind if k != "null"][0]
    if kind == "integer":
        if not isinstance(value, int) or isinstance(value, bool):
            return at + " is no integer"
        if not schema.get("minimum", value) <= value <= schema.get("maximum", value):
            return at + " is out of bounds"
    elif kind in kinds and not isinstance(value, kinds[kind]):
        return at + " is no " + kind
    if kind == "string" and len(value) > schema.get("maxLength", len(value)):
        return at + " is too long"
    if "pattern" in schema and not re.search(schema["pattern"], value):
        return at + " does not match its pattern"
    if kind == "array" and "items" in schema:
        for n, item in enumerate(value):
            wrong = valid(schema["items"], item, "%s[%d]" % (at, n))
            if wrong:
                return wrong
    if "enum" in schema and value not in schema["enum"]:
        return at + " is not one of its choices"
    if kind == "array" and len(value) > schema.get("maxItems", len(value)):
        return at + " has too many items"
    if kind == "object":
        for name in schema.get("required", []):
            if name not in value:
                return "%s lacks %s" % (at, name)
        for name, item in value.items():
            if name in schema.get("properties", {}):
                wrong = valid(schema["properties"][name], item, at + "." + name)
                if wrong:
                    return wrong
            elif schema.get("additionalProperties") is False:
                return "%s has an unknown %s" % (at, name)
    return None


def signature_type(text):
    """Reads a TypeScript type of the signatures into nested tuples. Returns it with the rest of the text."""
    parts = []
    while True:
        text = text.lstrip()
        if text.startswith("("):
            one, text = signature_type(text[1:])
            text = text.lstrip()[1:]
        elif text.startswith("{"):
            fields, text = {}, text[1:].lstrip()
            while not text.startswith("}"):
                rules = {}
                if text.startswith("/**"):
                    note, text = text[3:].split("*/", 1)
                    rules = {k: int(v) for k, v in re.findall(r"@(\w+) (-?\d+)", note)}
                name, maybe, text = re.match(r"\s*(\w+)(\??):(.*)", text, re.S).groups()
                kind, text = signature_type(text)
                fields[name] = (kind, bool(maybe), rules)
                text = text.lstrip().removeprefix(",").lstrip()
            one, text = fields, text[1:]
        else:
            one, text = re.match(r'("[^"]*"|\w+)(.*)', text, re.S).groups()
        while text.startswith("[]"):
            one, text = [one], text[2:]
        parts.append(one)
        if not text.lstrip().startswith("|"):
            return parts[0] if len(parts) == 1 else {"|": parts}, text
        text = text.lstrip()[1:]


def schema_type(schema):
    """The same from a JSON Schema."""
    kind, null = schema.get("type"), False
    if "enum" in schema:
        many = [json.dumps(c) for c in schema["enum"]]
        return many[0] if len(many) == 1 else {"|": many}
    if isinstance(kind, list):
        null, kind = "null" in kind, [k for k in kind if k != "null"][0]
    if kind == "string":
        texts = {None: "string", "^-?[0-9]+$": "Digits", "^[1-9][0-9]{0,19}$": "Id", "^(0|[1-9][0-9]{0,19})$": "Counter"}
        out = texts.get(schema.get("pattern"), "string")
    elif kind == "array":
        out = [schema_type(schema["items"]) if "items" in schema else "unknown"]
    elif kind == "object" and "properties" in schema:
        rules = {"minimum": "minimum", "maximum": "maximum", "maxLength": "maxBytes", "maxItems": "maxItems"}
        out = {n: (schema_type(p), n not in schema.get("required", []), {rules[k]: v for k, v in p.items() if k in rules})
               for n, p in schema["properties"].items()}
    else:
        out = {"integer": "number", "boolean": "boolean", "object": "object"}.get(kind, "unknown")
    return {"|": [out, "null"]} if null else out


def unlike(row):
    """What the signature of a method says otherwise than its schemas, or None."""
    text = row["signature"]
    head = "tools.%s(" % row["method"]
    if not text.startswith(head):
        return text
    text, given = text[len(head):], {}
    if not text.startswith(")"):
        given, text = signature_type(text)
    if not text.startswith("): Promise<"):
        return text
    text = text[len("): Promise<"):]
    show = text.startswith("Show & ")
    answer, text = signature_type(text.removeprefix("Show & "))
    if show:
        answer = dict({n: ("Digits" if n in ("epoch", "revision") else "string", False, {}) for n in ("method", "engine", "project", "log", "epoch", "revision")}, **answer)
    if text != ">":
        return text
    for side, one, other in (("input", given, schema_type(row["inputSchema"])), ("answer", answer, schema_type(row["outputSchema"]))):
        if one != other:
            return [side, one, other]
    return None


def modern_protocol():
    s = Server()
    found = s.modern("d", "server/discover")["result"]
    check("discover lists versions, capabilities and server", MODERN in found["supportedVersions"]
          and {"tools", "resources", "prompts"} <= set(found["capabilities"]) and found["resultType"] == "complete"
          and found["_meta"]["io.modelcontextprotocol/serverInfo"]["name"] == "freemix", found)
    check("cacheable results say how long and for whom", found["ttlMs"] >= 0 and found["cacheScope"] in ("private", "public"), found)
    listed = s.modern(1, "tools/list")["result"]
    check("tools/list is one page with schemas", "nextCursor" not in listed and listed["cacheScope"] == "private"
          and [t["name"] for t in listed["tools"]] == ["execute", "search"] and all(t["description"] and t["inputSchema"]["type"] == "object" and t["inputSchema"]["additionalProperties"] is False
                  and t["outputSchema"]["type"] == "object" and t["annotations"]["readOnlyHint"] is True for t in listed["tools"]), listed)
    wrong = s.ask(2, "tools/list", {"_meta": {VERSION: "1999-01-01", CAPS: {}}})
    check("an unknown version names the known ones", code(wrong) == -32022 and MODERN in wrong["error"]["data"]["supported"]
          and wrong["error"]["data"]["requested"] == "1999-01-01", wrong)
    check("missing metadata is refused", code(s.ask(3, "tools/list", {"_meta": {VERSION: MODERN}})) == -32602)
    check("an unknown method", code(s.modern(4, "tools/rename")) == -32601)
    check("an unknown tool", code(s.modern(5, "tools/call", {"name": "shell", "arguments": {}})) == -32602)
    check("a foreign cursor", code(s.modern(6, "tools/list", {"cursor": "zzz"})) == -32602)
    check("a missing resource", code(s.modern(7, "resources/read", {"uri": "file:///etc/passwd"})) == -32602)
    seen = s.modern(8, "resources/list")["result"]["resources"]
    for row in seen:
        page = s.modern(9, "resources/read", {"uri": row["uri"]})["result"]
        check("a listed resource can be read", page["contents"][0]["text"] and page["contents"][0]["uri"] == row["uri"], row)
    prompts = s.modern(10, "prompts/list")["result"]["prompts"]
    check("prompts are listed with descriptions", prompts and all(p["description"] for p in prompts), prompts)
    s.close()


def older_protocol():
    s = Server()
    check("a call before initialize is refused", "error" in s.ask(1, "tools/list"))
    hello = s.ask(2, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}})["result"]
    check("initialize agrees on the version", hello["protocolVersion"] == "2025-11-25" and "tools" in hello["capabilities"], hello)
    check("ping works before initialized", s.ask(3, "ping")["result"] == {})
    s.notify("notifications/initialized")
    check("tools/list after initialized", len(s.ask(4, "tools/list")["result"]["tools"]) == 2)
    check("a missing resource has the older code", code(s.ask(5, "resources/read", {"uri": "freemix://none"})) == -32002)
    s.close()
    s = Server()
    newer = s.ask(1, "initialize", {"protocolVersion": "2099-01-01", "capabilities": {}, "clientInfo": {"name": "c", "version": "1"}})
    check("an unknown version is answered with a known one", newer["result"]["protocolVersion"] == "2025-11-25", newer)
    s.close()


def framing():
    s = Server()
    body = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "server/discover", "params": {"_meta": META}}).encode() + b"\n"
    for i in range(0, len(body), 7):
        s.raw(body[i:i + 7])
        time.sleep(0.002)
    check("a message in small pieces is one message", s.line().get("id") == 1)
    s.raw(body + body.replace(b'"id": 1', b'"id": 2'))
    check("two messages in one write are two", [s.line().get("id"), s.line().get("id")] == [1, 2])
    s.raw(body.replace(b"\n", b"\r\n"))
    check("a carriage return is no part of the message", s.line().get("id") == 1)
    for name, data, want in [
        ("invalid JSON", b"{oops\n", -32700), ("invalid UTF-8", b'{"jsonrpc":"2.0","id":1,"method":"\xff\xfe"}\n', -32700),
        ("a batch", b"[" + body.strip() + b"]\n", -32600), ("a bare value", b"42\n", -32600),
        ("a null id", b'{"jsonrpc":"2.0","id":null,"method":"ping"}\n', -32600),
        ("a wrong jsonrpc", b'{"jsonrpc":"1.0","id":1,"method":"ping"}\n', -32600),
        ("a repeated member", b'{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}\n', -32600),
        ("deep nesting", b'{"jsonrpc":"2.0","id":1,"method":"ping","params":{"a":' + b"[" * 5000 + b"]" * 5000 + b"}}\n", -32700),
    ]:
        s.raw(data)
        answer = s.line()
        check(name + " is refused", answer is not None and code(answer) == want, answer)
    s.raw(b"\n   \n")
    s.notify("notifications/unknown", {"x": 1})
    s.raw(b'{"jsonrpc":"2.0","id":77,"result":{}}\n')
    check("blank lines, notifications and stray answers are not answered", s.line(0.4) is None)
    huge = b'{"jsonrpc":"2.0","id":9,"method":"ping","params":{"x":"' + b"a" * (3 << 20) + b'"}}\n'
    s.raw(huge)
    check("a line of 3 MiB is refused", code(s.line()) == -32600)
    check("the session survives all of it", "result" in s.modern(10, "server/discover"))
    s.raw(body.strip())
    s.proc.stdin.close()
    check("a last message without a newline is answered", s.line().get("id") == 1)
    check("the server ends after it", s.proc.wait(20) == 0)


def catalogue():
    s = Server()
    offset, rows = 0, {}
    total = None
    while offset is not None:
        page = s.tool("p%d" % offset, "search", {"all": True, "schema": True, "limit": 20, "offset": offset})["structuredContent"]
        for row in page["items"]:
            check("a method is listed once", row["path"] not in rows, row["path"])
            full = row["schema"]
            rows[row["path"]] = dict(full, method=row["path"], description=row["description"], signature=row["signature"], enabled="disabled" not in row,
                                     inputSchema=full["input"], outputSchema=full["output"])
        total = total or len(rows) + page["remaining"]
        check("each page says what remains", len(rows) + page["remaining"] == total and (page["next"] is None) == (page["remaining"] == 0), page["next"])
        offset = page["next"] and page["next"]["offset"]
    check("pages add up to the total", len(rows) == total and len(rows) > 300, len(rows))
    for name, row in rows.items():
        schema = row["inputSchema"]
        check("%s has a description, a grant and an example" % name, row["description"] and row["grant"] and schema["examples"], row)
        check("%s: the example fits the schema" % name, valid(schema, schema["examples"][0]) is None, valid(schema, schema["examples"][0]))
        check("%s: every argument is explained" % name, all(p.get("description") and p.get("type") for p in schema["properties"].values()), name)
        wrong = unlike(row)
        check("%s: the signature says what the schemas say" % name, wrong is None, wrong)
        hints = row["annotations"]
        check("%s: the hints say what it does" % name, hints["readOnlyHint"] is not row["write"]
              and set(hints) == ({"readOnlyHint", "destructiveHint", "idempotentHint"} if row["write"] else {"readOnlyHint"}), hints)
        if row["write"]:
            bound = set(schema["required"])
            # A program may leave retryKey to its host.
            check("%s names what it is bound to" % name, "project" in bound and "retryKey" in schema["properties"] and "retryKey" not in bound
                  and ("log" in bound or name.startswith("keys.")), name)
            check("%s is off without its grant" % name, row["enabled"] is False, name)
    for words, method in [("start recording", "recorders.set"), ("lower third", "titles.list"), ("fade to black", "switcher.black")]:
        got = s.tool("q", "search", {"query": words, "all": True})["structuredContent"]["items"]
        check("'%s' finds %s" % (words, method), method in [i["path"] for i in got], [i["path"] for i in got])
    # The description of `execute`: every namespace that this launch may use, and signatures that search repeats.
    tools = s.modern("about", "tools/list")["result"]
    about = tools["tools"][0]["description"]
    open_ = {n for n, r in rows.items() if r["enabled"]}
    check("the description names every namespace that is open", all("tools.%s (" % n.split(".")[0] in about for n in open_)
          and about.count("\ntools.") - about.count("Promise<Show") == len({n.split(".")[0] for n in open_}), about)
    pinned = [l.rsplit(" // ", 1)[0] for l in about.split("\n") if l.startswith("tools.") and ": Promise<" in l]
    check("its signatures are those of open methods", len(pinned) > 3 and all(p in [rows[n]["signature"] for n in open_] for p in pinned), pinned)
    check("the list of tools stays small", len(json.dumps(tools, ensure_ascii=False).encode()) < 16_384, len(json.dumps(tools)))
    same = s.tool("in", "execute", {"code": "return await search({ query: 'title', limit: 3 })"})["structuredContent"]["result"]
    check("search in a program answers like the tool", same == s.tool("out", "search", {"query": "title", "limit": 3})["structuredContent"], same)
    s.close()
    return rows


# What a program must not be able to do. None of these may find anything outside the VM or make a call.
ESCAPES = [
    "return process.env;", "return require('fs');", "return require('node:child_process');", "return require('./x.js');", "return eval('1');", "return Function('return 1')();",
    "return tools.show.get.constructor('return 1')();", "return await fetch('http://127.0.0.1');", "import x from 'fs'; return 1;",
    "return await import('fs');", "return `${process.pid}`;", "return globalThis.process.env;", "return new WebSocket('ws://127.0.0.1');",
    "return await tools.shell.run({cmd:'id'});", "return await tools['shell']['run']({cmd:'id'});", "return await tools.show.get({token:'x'});",
    "return \"a\".constructor.constructor(\"return 1\")();", "return await tools.inputs.get.call(null, { input: '1', role: 'admin' });",
    "return () => 1;", "return tools.show.get;",
]
# What a JavaScript writer expects to work, with its result.
LANGUAGE = [
    ("const a = [3, 1, 2]; a.filter(x => x > 1).length", 2),
    ("let n = 0; for (let i = 0; i < 5; i++) n += i; while (n < 20) n++; n", 20),
    ("async function f(x) { await sleep(1); return x * 2 } const r = await Promise.all([1, 2].map(f)); r", [2, 4]),
    ("try { throw new Error('a') } catch (e) { return e.message } finally { }", "a"),
    ("const { a, ...rest } = { a: 1, b: 2, c: 3 }; return [a, rest, [...new Set([1, 1, 2])]]", [1, {"b": 2, "c": 3}, [1, 2]]),
    ("class A { constructor(x) { this.x = x } get y() { return this.x + 1 } } new A(1).y", 2),
    ("switch (3) { case 3: return 'three'; default: return 'no' }", "three"),
    ("return [3, 1, 2].sort((a, b) => a - b).reduce((s, x) => s + x, '')", "123"),
    ("JSON.parse(JSON.stringify({ d: /b+/.exec('abbc')[0] }))", {"d": "bb"}),
    ("typeof Date.now()", "number"),
    ("[typeof fetch, typeof process, typeof XMLHttpRequest]", ["undefined"] * 3),
    ("Object.keys(tools).includes('show') && Object.keys(tools.show).includes('get')", True),
]


def code_mode():
    s = Server()
    for n, program in enumerate(ESCAPES):
        got = s.tool(n, "execute", {"code": program})
        check("a program is refused: " + program, got["isError"] is True
              and got["structuredContent"]["code"] in (
                  "invalid_code", "unknown_method", "unknown_field", "invalid_argument", "code_failed", "code_stopped"), got)
        check("nothing ran: " + program, got["structuredContent"]["completed"] == [], got)
    for n, (program, want) in enumerate(LANGUAGE):
        got = s.tool("l%d" % n, "execute", {"code": program})
        check("JavaScript works: " + program, got["structuredContent"].get("result") == want and got["isError"] is False, got)
    for name, program in [("an endless loop", "while (true) {}"), ("a growing list", "const a = []; for (;;) a.push('x'.repeat(1000) + a.length)"),
                          ("a loop that catches everything", "for (;;) { try { for (;;) {} } catch {} }"), ("a large result", "return 'x'.repeat(300000)")]:
        began = time.time()
        got = s.tool(name, "execute", {"code": program})
        check(name + " is stopped in words", got["isError"] and got["structuredContent"]["code"] == "code_limit"
              and time.time() - began < 30, str(got)[:400])
    got = s.tool("deep", "execute", {"code": "const f = n => f(n + 1) + 1; f(0)"})
    check("endless recursion is stopped", got["isError"], str(got)[:400])
    got = s.tool("big", "execute", {"code": "return '" + "x" * 66_000 + "';"})
    check("a long program is refused", got["structuredContent"]["code"] in ("too_large", "invalid_argument"), got)
    got = s.tool("nest", "execute", {"code": "return " + "(" * 3000 + "1" + ")" * 3000 + ";"})
    check("a deep program is an answer, not a crash", isinstance(got["isError"], bool), got)
    got = s.tool("line", "execute", {"code": "const a = 1;\nconst b = ;"})["structuredContent"]
    check("a slip is told with its place", got["code"] == "invalid_code" and got["line"] == 2, got)
    got = s.tool("log", "execute", {"code": "console.log('one', 2); 3"})["structuredContent"]
    check("console.log comes back", got["logs"] == ["one 2"] and got["result"] == 3, got)
    got = s.tool("wait", "execute", {"code": "const a = Date.now(); await sleep(300); Date.now() - a"})["structuredContent"]
    check("sleep takes its time", 290 <= got["result"] < 5000, got)
    got = s.tool("dry", "execute", {"code": "return 1", "dry": True})["structuredContent"]
    check("a dry run lists its changes", got["result"] == 1 and got["writes"] == [], got)
    check("the server is well after all of it", s.tool("ok", "execute", {"code": "1 + 1"})["structuredContent"]["result"] == 2)
    s.close()


def refusals():
    s = Server()
    for name, arguments, want in [
        ("an unknown method", ("show.erase", {}), "unknown_method"),
        ("an unknown argument", ("inputs.get", {"input": "1", "role": "admin"}), "unknown_field"),
        ("a missing argument", ("inputs.get", {}), "missing_field"),
        ("a wrong type", ("inputs.get", {"input": 1}), "invalid_argument"),
        ("a write without its grant", ("browser.type", {"text": SECRET}), "grant_required"),
    ]:
        got = s.call(name, *arguments)
        check(name + " is a tool error", got["isError"] is True and got["structuredContent"]["code"] == want, got)
        check(name + " shows the way", want == "grant_required" or "tools." in got["structuredContent"]["hint"], got)
        check(name + " does not repeat the text", SECRET not in json.dumps(got), got)
    check("a wrong argument of the tool itself", s.tool("t", "search", {"limit": 500})["isError"] is True)
    if PHASE == "offline":
        got = s.call("o", "show.get")
        check("an absent daemon is said to be absent", got["structuredContent"]["code"] == "unavailable"
              and got["structuredContent"]["retryable"] is True, got)
    s.close()


def answers(rows):
    """What each read that can be asked without more knowledge answers with, against what the catalogue says."""
    s = Server(token=EDITOR)
    project = s.call(1, "show.get")["structuredContent"]["project"]
    s.close()
    s = Server("--project", project, "--grant", "graphics-read", token=EDITOR)
    always = {"method", "engine", "project", "log", "epoch", "revision"}
    told = 0

    def state():
        """All that a read could have changed and that a read can see."""
        out = {}
        for n, method in enumerate(["shortcuts.list", "alerts.rules", "scripts.list", "feeds.mappings", "cues.list", "clocks.list", "history.get", "surfaces.list"]):
            if method in rows and not rows[method]["write"]:
                data = dict(s.call("state%d" % n, method)["structuredContent"])
                data.pop("frame", None)
                out[method] = data
        return out
    before = state()
    for name, row in rows.items():
        needs = set(row["inputSchema"]["required"])
        if row["write"] or needs or row["grant"] not in ("inspect", "graphics-read"):
            continue
        got = s.call(name, name)
        data = got["structuredContent"]
        if got["isError"]:
            check(name + " is unavailable, not broken", data["code"] in ("unavailable", "not_found", "invalid_argument"), data)
            continue
        if name == "installation.check":  # It looks at this machine and asks no daemon, so it has no show to name.
            check(name + " names no show", not always & set(data) and data["checks"], data)
            continue
        check(name + " carries its identity", always <= set(data), data)
        told += 1
    check("most reads answer", told > 40, told)
    after = state()
    check("no read changed anything", after == before, [k for k in before if after[k] != before[k]])
    s.close()
    return told


# Reads of things that this show does not have, with the refusal that says so.
ABSENT = {
    "medialists.get": "not_found", "pages.get": "invalid_command", "pages.list": "invalid_command",
    "keys.list": "unavailable",
    "scripts.get": "not_found", "scripts.wat": "not_found", "scripts.try": "not_found",
    "streams.compare": "not_found",
    # The simulated input has no single green or blue backing to key out.
    "scenes.proposeKey": "conflict",
}


def png_size(text):
    data = base64.b64decode(text)
    return struct.unpack(">II", data[16:24]) if data[:8] == b"\x89PNG\r\n\x1a\n" and data[-8:-4] == b"IEND" else None


def every_answer(rows):
    """Asks every read with real IDs, in a show that has one of most things, and holds each answer against its own schema."""
    grants = [w for g in ("graphics-read", "edit", "media", "audio", "clocks", "automation", "replay", "history", "station", "pairing", "switch", "stream")
              for w in ("--grant", g)]
    s = Server(token=EDITOR)
    project = s.call(1, "show.get")["structuredContent"]["project"]
    s.close()
    s = Server("--project", project, *grants, token=EDITOR)
    made = 0

    def call(method, **args):
        return s.call(method, method, args)

    def ok(method, **args):
        got = call(method, **args)
        check(method + " with real IDs", got["isError"] is False, got)
        return got["structuredContent"]

    def write(method, **args):
        nonlocal made
        made += 1
        show = ok("show.get")
        got = ok(method, **dict(args, project=show["project"], log=show["log"], revision=show["revision"], retryKey="answers.%d" % made))
        fits(method, got)
        return got

    def fits(method, answer):
        found = s.tool("find", "search", {"query": method, "all": True, "schema": True})["structuredContent"]["items"]
        check(method + " is found by its path with the schema of its answer", len(found) == 1 and found[0]["path"] == method, found)
        found = [found[0]["schema"]]
        schema = found[0]["output"]
        check(method + ": the example fits the schema", valid(schema, found[0]["answerExample"]) is None, valid(schema, found[0]["answerExample"]))
        wrong = valid(schema, answer, method)
        check(method + " answers by its own schema", wrong is None, [wrong, answer])

    write("designs.create", title="90", name="Strap", preset="lower_third", width=1920, height=1080)
    write("scenes.create", name="Answers")
    scene = ok("scenes.list")["scenes"][-1]["scene"]
    place = {"x": 0, "y": 0, "width": 640, "height": 360, "quarterTurns": 0, "tiltMillidegrees": 0, "anchorX": 5000, "anchorY": 5000}
    write("scenes.addLayer", scene=scene, layer="1", index=0, name="Guest", input="1", enabled=True, zOrder=0, geometry=place)
    write("sets.create", scene=scene)
    write("grades.addLibrary", name="Warm", exposure=0, contrast=1000, saturation=1000, temperature=5600, tint=0)
    write("clocks.create", clock="7", name="Countdown", kind="count_down", format="ms", preset_ms=300000)
    write("cuesheets.create", list="7", name="Answers", cues=[{"cue": "1", "name": "A", "autoFollow": False, "steps": [
        {"kind": "cut"}, {"kind": "page", "input": "preview", "page": 2},
        {"kind": "visual", "scene": scene, "layer": "1", "key": "tint", "index": 0, "millionths": 500000}]}])
    write("shortcuts.save", shortcut="7", create=True, name="Answers", enabled=True, steps=["cut"])

    write("mixes.configure", mix=2, name="Stage", program="1", preview="2")
    write("mixes.tbarStart", mix=2, effect="fade")
    write("mixes.tbarMove", mix=2, position=5000)
    halfway = ok("mixes.list")["items"]
    check("a held T-bar shows its place", [m.get("tbar", "absent") for m in halfway if m["mix"] == 2] == [{"effect": "fade", "position": 5000}], halfway)
    write("mixes.tbarFinish", mix=2)
    after = [m for m in ok("mixes.list")["items"] if m["mix"] == 2][0]
    check("the T-bar of a mix puts its preview on program", "2" in after["program"], [halfway, after])
    # The same on the main mix, whose preview goes to Program and back.
    def main_mix():
        return [m for m in ok("mixes.list")["items"] if m["mix"] == 1][0]

    began = main_mix()
    check("nobody holds the main T-bar", began["tbar"] is None and began["program"] != began["preview"], began)
    write("mixes.tbarStart", mix=1, effect="wipe")
    write("mixes.tbarMove", mix=1, position=2500)
    held = main_mix()
    check("the main T-bar is held where it was put, with its program on air", held["tbar"] == {"effect": "wipe", "position": 2500} and held["program"] == began["program"], held)
    write("mixes.tbarCancel", mix=1)
    left = main_mix()
    check("a cancelled T-bar leaves the main mix as it was", left["tbar"] is None and (left["program"], left["preview"]) == (began["program"], began["preview"]), [began, left])
    for turn in range(2):
        write("mixes.tbarStart", mix=1, effect="fade")
        write("mixes.tbarFinish", mix=1)
        now = main_mix()
        want = (began["preview"], began["program"]) if turn == 0 else (began["program"], began["preview"])
        check("the main T-bar puts the preview on Program", now["tbar"] is None and (now["program"], now["preview"]) == want, [began, now])

    # What the daemon refuses must come back as a refusal, with nothing changed.
    show = ok("show.get")
    refused = call("mixes.tbarMove", mix=2, position=1, project=show["project"], log=show["log"], revision=show["revision"], retryKey="answers.tbar")
    check("a T-bar that nobody holds does not move", refused["isError"] and not refused["structuredContent"]["unknown"], refused)
    check("and the show is as it was", ok("show.get")["revision"] == show["revision"])

    title = ok("titles.get", title="90")
    still = ok("titles.preview", title="90", titleRevision=title["titleRevision"], width=160, height=90)
    check("a still is a PNG of the size asked", png_size(still["base64"]) == (160, 90), still)
    uri = "freemix://titles/90/preview"
    read = s.ask("still", "resources/read", {"uri": uri, "_meta": META})["result"]["contents"]
    check("a title's still is a resource", len(read) == 1 and read[0]["uri"] == uri and read[0]["mimeType"] == "image/png" and png_size(read[0]["blob"]) == (320, 180), read)
    none = s.ask("none", "resources/read", {"uri": "freemix://titles/91/preview", "_meta": META})
    check("the still of no title is an error", "error" in none and "not_found" in none["error"]["message"], none)

    given = {"input": "1", "scene": scene, "title": "90", "list": "7", "channel": 1, "target": "input", "titleRevision": title["titleRevision"], "at": ok("show.get")["revision"]}
    special = {
        "animation.tracks": {"owner": "scene", "id": scene}, "animation.targets": {"owner": "title", "id": "90", "at": call("animation.tracks", owner="title", id="90")["structuredContent"]["revision"]},
        "grades.preview": {"target": "input", "input": "1", "exposure": 100, "contrast": 1000, "saturation": 1000, "temperature": 6500, "tint": 0},
        "keys.test": {"does": "take 2"}, "medialists.get": {"input": "1"}, "dsp.get": {"input": "1"}, "support.read": {"bundle": "9"},
        "data.preview": {"mapping": "none"}, "plugins.parameters": {"input": "1", "slot": 1}, "scripts.get": {"script": "1"},
        "streams.compare": {"target": "1"}, "data.test": {"source": "scores", "format": "csv", "folder": "desk", "path": "scores.csv"},
        "triggers.get": {"input": "1"}, "replay.list": {"list": "1"}, "reels.get": {"reel": "1"},
    }
    answered, absent, odd = 0, [], []
    for name, row in rows.items():
        if row["write"]:
            continue
        needs = row["inputSchema"]["required"]
        args = special.get(name) or {k: given.get(k, row["inputSchema"]["examples"][0].get(k)) for k in needs}
        got = call(name, **args)
        data = got["structuredContent"]
        if got["isError"]:
            absent.append((name, data["code"], data["message"]))
            if data["code"] != ABSENT.get(name, "unavailable"):
                odd.append(data)
            continue
        fits(name, data)
        answered += 1
    print("not in this show:", absent)
    check("a read without an answer says what is missing", not odd, [o["path"] + " " + o["code"] for o in odd])
    s.close()
    return answered, made


def load():
    """Many quick calls. The daemon admits 32 new sessions of one token at once and then 32 a second; no call may be lost to that."""
    ask = {"name": "execute", "arguments": {"code": "return await tools.show.get({})"}}
    s = Server()
    begun = time.monotonic()
    for n in range(1000):
        got = s.call(n, "show.get" if n % 3 else "cues.list")
        check("call %d of 1000 in a row is answered" % (n + 1), got["isError"] is False, got)
    row = time.monotonic() - begun
    for n in range(200):
        s.post("c%d" % n, "tools/call", dict(ask, _meta=META))
    for n in range(200):
        got = s.line()
        check("call %d of 200 at once is answered in turn" % (n + 1), got is not None and got.get("id") == "c%d" % n
              and got["result"]["isError"] is False, got)
    # The daemon ends a session after 15 seconds of rest.
    time.sleep(17)
    got = s.call("rest", "show.get")
    check("a call after a long rest is answered", got["isError"] is False, got)
    s.close()
    begun = time.monotonic()
    many = [subprocess.Popen([CLI, "agent", "call", "show.get", "--control", CONTROL], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE,
                             stderr=subprocess.PIPE, env=dict(os.environ, FREEMIX_CONTROL_TOKEN=TOKEN)) for _ in range(200)]
    failed = []
    for one in many:
        out, err = one.communicate(timeout=120)
        if one.returncode != 0 or json.loads(out)["method"] != "show.get":
            failed.append([one.returncode, err.decode()[:300]])
    check("200 agent calls at once are all answered", not failed, [len(failed), failed[:3]])
    return row, time.monotonic() - begun


def live():
    s = Server()
    show = s.call(1, "show.get")["structuredContent"]
    program = "".join("const v%d = await tools.show.get({});" % i for i in range(12)) + "return v11.revision;"
    params = {"name": "execute", "arguments": {"code": program}, "_meta": dict(META, progressToken="tick")}
    s.post("run", "tools/call", params)
    steps = []
    while True:
        message = s.line()
        if message.get("method") != "notifications/progress":
            break
        check("progress names its token", message["params"]["progressToken"] == "tick", message)
        steps.append(message["params"]["progress"])
    check("progress only rises, once per call", steps == list(range(1, 13)), steps)
    check("the answer follows its progress", message["id"] == "run" and message["result"]["structuredContent"]["result"] == show["revision"], message)

    # The cancellation is in the pipe before the first call is done, and the next request waits behind it.
    s.post("gone", "tools/call", params)
    s.notify("notifications/cancelled", {"requestId": "gone"})
    s.post("next", "tools/call", {"name": "execute", "arguments": {"code": "return await tools.show.get({})"}, "_meta": META})
    while True:
        message = s.line()
        if message.get("method") != "notifications/progress":
            break
    check("a cancelled request is never answered", message.get("id") == "next", message)
    s.notify("notifications/cancelled", {"requestId": "next"})
    check("a late cancellation changes nothing", s.line(0.4) is None)
    s.close()

    s = Server("--project", show["project"], "--grant", "edit")
    guard = {"project": show["project"], "log": show["log"], "revision": show["revision"]}
    denied = s.call(1, "shortcuts.remove", dict(guard, retryKey="conf.0", shortcut="1"))
    check("a token without the role is told which one", denied["structuredContent"]["code"] == "permission_denied"
          and "'graphics'" in denied["structuredContent"]["message"], denied)
    s.close()

    s = Server("--project", show["project"], "--grant", "edit,switch,media", token=EDITOR)
    tools = s.modern(1, "tools/list")["result"]["tools"]
    check("a launch that may write says so", any(t["annotations"]["readOnlyHint"] is False for t in tools), tools)
    shortcut = {"shortcut": "901", "create": True, "name": "Conformance", "enabled": True, "steps": ["title:3:1:" + SECRET]}
    first = s.call(2, "shortcuts.save", dict(guard, retryKey="conf.1", **shortcut))
    check("a granted change has a receipt", first["isError"] is False and first["structuredContent"]["accepted"] is True, first)
    again = s.call(3, "shortcuts.save", dict(guard, retryKey="conf.1", **shortcut))
    check("the same request again gives the same receipt", again["structuredContent"] == first["structuredContent"], again)
    other = s.call(4, "shortcuts.save", dict(guard, retryKey="conf.1", **dict(shortcut, name="Other")))
    check("a key used for something else conflicts", other["structuredContent"]["code"] == "conflict", other)
    stale = s.call(5, "shortcuts.save", dict(guard, retryKey="conf.2", **dict(shortcut, shortcut="902")))
    check("a change from an old revision conflicts", stale["structuredContent"]["code"] == "revision_conflict"
          and stale["structuredContent"]["currentRevision"] == first["structuredContent"]["revision"], stale)
    foreign = s.call(6, "shortcuts.save", dict(guard, retryKey="conf.3", log="other", **shortcut))
    check("a change for another daemon run is refused", foreign["structuredContent"]["code"] == "identity_mismatch", foreign)
    rows = s.call(7, "shortcuts.list")["structuredContent"]
    check("the change is there once", [r["name"] for r in rows["items"]].count("Conformance") == 1, rows)
    typed = s.call(8, "browser.type", dict(
        guard, retryKey="conf.4", revision=rows["revision"], input="1", run="1", generation="1", page="1", text=SECRET))
    check("typing into a page that is not there is refused", typed["isError"] is True, typed)
    noise = s.close()
    check("typed text never comes back", SECRET.encode() not in s.seen + noise)


modern_protocol()
print("PASS conformance %s: %s requests, errors, resources and prompts" % (PHASE, MODERN))
older_protocol()
print("PASS conformance %s: the older handshake" % PHASE)
framing()
print("PASS conformance %s: framing, broken and oversized messages" % PHASE)
rows = catalogue()
print("PASS conformance %s: %d methods with schemas, examples and guards" % (PHASE, len(rows)))
code_mode()
print("PASS conformance %s: %d programs that must not run, and the limits" % (PHASE, len(ESCAPES)))
refusals()
print("PASS conformance %s: refusals as tool errors" % PHASE)
if PHASE == "live":
    print("PASS conformance live: %d reads without arguments answer and change nothing" % answers(rows))
    print("PASS conformance live: %d reads and %d changes answer by their own schemas" % every_answer(rows))
    live()
    print("PASS conformance live: progress, cancellation, receipts and secrets")
    print("PASS conformance live: 1000 calls in a row in %.1f s, 200 at once, 200 programs at once in %.1f s, none lost" % load())
print("PASS conformance %s: %d checks" % (PHASE, count))
