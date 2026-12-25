"""`freemix-cli mcp` driven by the official Python SDK.

usage: mcp_sdk_client.py CLI HOST:PORT auto|legacy|2026-07-28
"""
import base64
import json
import os
import sys

import anyio
from mcp import Client, MCPError, StdioServerParameters

CLI, CONTROL, MODE = sys.argv[1:]
TOKEN = os.environ["FREEMIX_CONTROL_TOKEN"]
count = 0


def check(name, good, detail=None):
    global count
    count += 1
    if not good:
        print(("FAIL Python %s: %s: %r" % (MODE, name, detail)).replace(TOKEN, "[token]")[:1500], flush=True)
        os._exit(1)


async def fails(name, code, work):
    try:
        got = await work
    except MCPError as e:
        check("%s fails with %s" % (name, code), e.error.code == code, e.error)
        return e.error
    check(name + " is refused", False, got)


def server(*more):
    return StdioServerParameters(command=CLI, args=["mcp", "--control", CONTROL, *more], env={"FREEMIX_CONTROL_TOKEN": TOKEN})


async def call(c, method, **args):
    # The SDK holds each answer against the tool's output schema.
    got = await c.call_tool("execute", {"code": "return await tools.%s(%s)" % (method, json.dumps(args))})
    if not got.is_error:
        got.structured_content = got.structured_content["result"]
    return got


async def reads():
    async with Client(server(), mode=MODE, read_timeout_seconds=30) as c:
        want = "2025-11-25" if MODE == "legacy" else "2026-07-28"
        check("the version is the newest that both know", c.protocol_version == want, c.protocol_version)
        if MODE != "2026-07-28":  # A pinned version is adopted without a question.
            can = c.server_capabilities
            check("it offers tools, resources and prompts", can.tools and can.resources and can.prompts, can)
            check("it says how to begin", "show.get" in (c.instructions or ""), c.instructions)
        tools = (await c.list_tools()).tools
        check("there are two tools", [t.name for t in tools] == ["execute", "search"], tools)
        found = await c.call_tool("search", {"query": "show.get"})
        check("search finds the method", found.structured_content["items"][0]["path"] == "show.get", found)
        show = (await call(c, "show.get")).structured_content
        ran = await c.call_tool("execute", {"code": "const a = await tools.show.get({}); return a.revision;"})
        check("a program answers", ran.structured_content["result"] == show["revision"], ran)

        listed = await c.list_resources()
        check("the resources fit on one page", len(listed.resources) > 10 and listed.next_cursor is None, listed.next_cursor)
        await fails("an unknown cursor", -32602, c.list_resources(cursor="nowhere"))
        for r in listed.resources:
            got = (await c.read_resource(r.uri)).contents
            check("%s is what the list says" % r.uri, len(got) == 1 and got[0].mime_type == r.mime_type and got[0].text, got)
        check("there are templates", len((await c.list_resource_templates()).resource_templates) == 2)
        await fails("an unknown resource", -32602 if want == "2026-07-28" else -32002, c.read_resource("freemix://nothing"))
        prompt = (await c.list_prompts()).prompts[0]
        made = await c.get_prompt(prompt.name, {a.name: "take input 2" for a in prompt.arguments or [] if a.required})
        check("a prompt is made", len(made.messages) > 0, made)
        if want == "2026-07-28":
            async with c.listen(resources_list_changed=True):
                check("it takes a subscription", True)

        denied = await call(c, "switcher.cut", project=show["project"], log=show["log"], revision=show["revision"], retryKey="py.denied")
        check("a change without its grant is a tool error", denied.is_error and denied.structured_content["code"] == "grant_required", denied)
        await fails("an unknown tool", -32602, c.call_tool("freemix_nothing", {}))
        large = await c.call_tool("execute", {"code": "return 1;" + " " * 70_000})
        check("a program over 64 KiB is refused", large.is_error, large)

        program = "".join("const v%d = await tools.show.get({});" % i for i in range(12)) + "return v11.revision;"
        steps = []

        async def progress(done, total, message):
            steps.append(done)
        await c.call_tool("execute", {"code": program}, progress_callback=progress)
        check("progress rises once per call", steps == list(range(1, 13)), steps)
        with anyio.move_on_after(0.005) as scope:
            await c.call_tool("execute", {"code": program})
        check("after a cancelled call the server goes on", (await call(c, "show.get")).structured_content["revision"] == show["revision"])
        return show, c.protocol_version, scope.cancelled_caught


async def changes(show):
    async with Client(server("--project", show["project"], "--grant", "edit", "--grant", "switch", "--grant", "graphics-read"), mode=MODE, read_timeout_seconds=30) as c:
        async def guard(key):
            s = (await call(c, "show.get")).structured_content
            return {"project": s["project"], "log": s["log"], "revision": s["revision"], "retryKey": key}
        mark = "py.%s.%d" % (MODE, os.getpid())
        took = await guard(mark)
        cut = await call(c, "switcher.cut", **took)
        check("a change is accepted", cut.structured_content.get("accepted") is True, cut)
        again = await call(c, "switcher.cut", **took)
        check("and acts once", again.structured_content.get("command") == cut.structured_content["command"], again)
        title = str(100_000 + os.getpid())
        made = await call(c, "designs.create", title=title, name="Strap " + title, preset="lower_third", width=1920, height=1080, **await guard(mark + ".title"))
        check("a title is made", made.structured_content.get("accepted") is True, made)
        still = (await c.read_resource("freemix://titles/%s/preview" % title)).contents[0]
        check("its still is a PNG resource", still.mime_type == "image/png" and base64.b64decode(still.blob)[:8] == b"\x89PNG\r\n\x1a\n", still)


show, version, stopped = anyio.run(reads)
anyio.run(changes, show)
print("PASS Python %s: %d checks, protocol %s, a cancelled call was %s" % (MODE, count, version, "stopped" if stopped else "already answered"))
