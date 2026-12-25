"""Drives one `freemix-cli mcp` process. Used by mcp_smoke.sh.

usage: mcp_client.py CLI HOST:PORT offline|live
"""
import json
import os
import queue
import subprocess
import sys
import threading

cli, control, phase = sys.argv[1:]
server = subprocess.Popen([cli, "mcp", "--control", control], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE)
lines = queue.Queue()
errors = []


def pump():
    for line in server.stdout:
        lines.put(line)
    lines.put(None)


threading.Thread(target=pump, daemon=True).start()
drain = threading.Thread(target=lambda: errors.append(server.stderr.read()), daemon=True)
drain.start()


def check(name, good, detail=None):
    if not good:
        print("FAIL %s: %s" % (name, json.dumps(detail)[:1500]), file=sys.stderr)
        server.kill()
        sys.exit(1)
    print("PASS mcp %s: %s" % (phase, name))


def send(raw):
    server.stdin.write(raw + b"\n")
    server.stdin.flush()


def receive():
    try:
        line = lines.get(timeout=20)
    except queue.Empty:
        check("the server answers within 20 seconds", False)
    if line is None:
        check("the server stays open", False, server.poll())
    if not line.endswith(b"\n"):
        check("every message ends with a newline", False, repr(line))
    message = json.loads(line.decode("utf-8"))
    if message.get("jsonrpc") != "2.0" or ("result" in message) == ("error" in message):
        check("every answer is JSON-RPC 2.0", False, message)
    return message


def request(ident, method, params):
    send(json.dumps({"jsonrpc": "2.0", "id": ident, "method": method, "params": params}).encode())
    answer = receive()
    if answer.get("id") != ident:
        check("answers carry the id of their request", False, answer)
    return answer


def tool(ident, name, arguments):
    answer = request(ident, "tools/call", {"name": name, "arguments": arguments})
    result = answer.get("result", {})
    content = result.get("content", [])
    if len(content) != 1 or json.loads(content[0]["text"]) != result.get("structuredContent"):
        check("text and structured content agree", False, answer)
    return result


answer = request(1, "initialize", {"protocolVersion": "2025-11-25", "capabilities": {},
                                   "clientInfo": {"name": "e2e", "version": "1"}})
result = answer.get("result", {})
check("initialize", result.get("protocolVersion") == "2025-11-25" and "tools" in result.get("capabilities", {})
      and result.get("serverInfo", {}).get("name") == "freemix", answer)
send(b'{"jsonrpc":"2.0","method":"notifications/initialized"}')

answer = request("list", "tools/list", {})
tools = {t["name"]: t for t in answer.get("result", {}).get("tools", [])}
check("tools/list", set(tools) == {"search", "execute"}
      and all(t["inputSchema"]["type"] == "object" and t["annotations"]["readOnlyHint"] for t in tools.values()), answer)

result = tool(3, "search", {"query": "show.get"})
check("search", result.get("isError") is False
      and any(i["path"] == "show.get" and i["signature"].startswith("tools.show.get(") for i in result["structuredContent"]["items"]), result)

send(b'{"jsonrpc":"2.0","id":4,"method":')
answer = receive()
check("a malformed line is a parse error", answer.get("error", {}).get("code") == -32700 and answer.get("id") is None, answer)
check("the session survives a malformed line", request(5, "ping", {}).get("result") == {})
check("an unknown method is refused", request(6, "tools/none", {}).get("error", {}).get("code") == -32601)

program = "const s = await tools.show.get({}); const l = await tools.inputs.list({ limit: 1 }); return { r: s.revision, n: l.items.length };"
if phase == "offline":
    result = tool(7, "execute", {"code": "return await tools.show.get({})"})
    check("an absent daemon is a tool error", result.get("isError") is True
          and result["structuredContent"]["code"] == "unavailable" and result["structuredContent"]["retryable"] is True, result)
else:
    result = tool(7, "execute", {"code": "return await tools.show.get({})"})
    show = result.get("structuredContent", {}).get("result", {})
    check("one method", result.get("isError") is False and show.get("method") == "show.get"
          and show.get("revision", "").isdigit(), result)
    result = tool(8, "execute", {"code": program})
    done = result.get("structuredContent", {})
    check("execute", result.get("isError") is False and int(done["calls"]) == 2 and done["completed"] == []
          and done["result"] == {"r": show["revision"], "n": 1}, result)
    result = tool(9, "execute", {"code": "return await tools.switcher.cut({})"})
    check("a write without a grant is a tool error", result.get("isError") is True
          and result["structuredContent"]["code"] == "grant_required", result)

server.stdin.close()
try:
    code = server.wait(timeout=20)
except subprocess.TimeoutExpired:
    check("the server ends at EOF", False)
drain.join(5)
check("EOF ends the server with exit 0", code == 0 and lines.get(timeout=5) is None, code)
noise = b"".join(errors)
check("stderr is empty and holds no token", noise == b"" and os.environ["FREEMIX_CONTROL_TOKEN"].encode() not in noise,
      len(noise))
