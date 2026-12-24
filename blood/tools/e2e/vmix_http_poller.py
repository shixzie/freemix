#!/usr/bin/env python3
"""A button-panel style client for the vMix HTTP Web API (standard library only).

Written from vMix's public documentation; README.md lists every source and
every assumption.

  vmix_http_poller.py --url http://HOST:8088 --seconds 10
  vmix_http_poller.py --url http://HOST:8088 send Fade --input 2 --duration 1000
  vmix_http_poller.py --url http://HOST:8088 selftest

`selftest` operates the switcher: it changes preview, program, an overlay,
fade to black and one title text, and puts them back afterwards.

Exit status: 0 good, 1 something failed, 2 usage, 3 refused (401/403) and
nothing else failed.
"""

import argparse
import base64
import http.client
import json
import re
import socket
import ssl
import statistics
import sys
import time
import xml.etree.ElementTree as ET
from urllib.parse import quote, urlencode, urljoin, urlsplit

MAX_BODY = 32 * 1024 * 1024
REFUSALS = (401, 403)
GUID = re.compile(r"[0-9a-fA-F]{8}(-[0-9a-fA-F]{4}){3}-[0-9a-fA-F]{12}")
INTEGER = re.compile(r"[0-9]+")
DECIMAL = re.compile(r"-?[0-9]+(\.[0-9]+)?([eE][-+]?[0-9]+)?")
VERSION = re.compile(r"[0-9]+(\.[0-9]+){1,3}")


# --------------------------------------------------------------------- HTTP

class Reply:
    """One HTTP exchange. `error` is set when no complete answer arrived."""

    def __init__(self, url):
        self.url = url
        self.status = None
        self.reason = ""
        self.headers = {}
        self.body = b""
        self.ms = 0.0
        self.error = None

    @property
    def refused(self):
        return self.status in REFUSALS

    def text(self, limit=200):
        text = " ".join(self.body.decode("utf-8", "replace").split())
        return text if len(text) <= limit else text[:limit] + "..."

    def describe(self):
        if self.error:
            return self.error
        body = f"body {self.text()!r}" if self.body else "empty body"
        return f"HTTP {self.status} {self.reason}".rstrip() + f", {body}"


class Client:
    def __init__(self, base, headers, timeout):
        parts = urlsplit(base)
        self.scheme = parts.scheme
        self.host = parts.hostname
        self.port = parts.port or (443 if parts.scheme == "https" else 80)
        self.prefix = parts.path.rstrip("/")
        self.headers = headers
        self.timeout = timeout

    def get(self, target, timeout=None):
        """GET one target on a new connection, bounded by an overall deadline."""
        timeout = timeout or self.timeout
        reply = Reply(target)
        start = time.monotonic()
        deadline = start + timeout
        kind = http.client.HTTPConnection
        extra = {}
        if self.scheme == "https":
            kind = http.client.HTTPSConnection
            extra["context"] = ssl.create_default_context()
        conn = kind(self.host, self.port, timeout=timeout, **extra)
        try:
            conn.connect()
            sock = conn.sock
            conn.request("GET", target, headers=self.headers)
            sock.settimeout(max(0.001, deadline - time.monotonic()))
            answer = conn.getresponse()
            reply.status, reply.reason = answer.status, answer.reason
            reply.headers = {k.lower(): v for k, v in answer.getheaders()}
            chunks, size = [], 0
            while not answer.isclosed():
                left = deadline - time.monotonic()
                if left <= 0:
                    raise socket.timeout()
                sock.settimeout(left)
                chunk = answer.read1(65536)
                if not chunk:
                    break
                chunks.append(chunk)
                size += len(chunk)
                if size > MAX_BODY:
                    reply.error = f"body larger than {MAX_BODY} bytes"
                    break
            reply.body = b"".join(chunks)
            if answer.length and not reply.error:
                reply.error = (f"body truncated: Content-Length promised "
                               f"{size + answer.length} bytes, received {size}")
        except ConnectionRefusedError:
            reply.error = f"connection refused by {self.host}:{self.port}"
        except socket.timeout:
            reply.error = f"no complete answer within {timeout * 1000:.0f} ms"
        except (OSError, http.client.HTTPException) as exc:
            reply.error = f"{type(exc).__name__}: {exc}"
        finally:
            conn.close()
        reply.ms = (time.monotonic() - start) * 1000
        return reply

    def state(self):
        """GET /api, following at most one redirect on the same server."""
        reply = self.get(self.prefix + "/api")
        if reply.status in (301, 302, 307, 308) and "location" in reply.headers:
            here = f"{self.scheme}://{self.host}:{self.port}{self.prefix}/api"
            there = urlsplit(urljoin(here, reply.headers["location"]))
            port = there.port or (443 if there.scheme == "https" else 80)
            if (there.scheme, there.hostname, port) == (self.scheme, self.host, self.port):
                query = f"?{there.query}" if there.query else ""
                return self.get((there.path or "/") + query)
        return reply

    def function(self, name, input=None, value=None, duration=None,
                 selected_name=None, selected_index=None):
        pairs = [("Function", name), ("Input", input), ("Value", value),
                 ("Duration", duration), ("SelectedName", selected_name),
                 ("SelectedIndex", selected_index)]
        query = urlencode([(k, v) for k, v in pairs if v is not None],
                          quote_via=quote, safe="")
        # A server may hold the answer until the transition is over.
        return self.get(f"{self.prefix}/api/?{query}",
                        self.timeout + (duration or 0) / 1000)


# ---------------------------------------------------------- state document

class State:
    """What the panel keeps. A field that was missing or malformed is None."""

    def __init__(self):
        self.version = self.edition = None
        self.inputs = []
        self.overlays = {}
        self.preview = self.active = None
        self.transitions = []
        self.flags = {}
        self.audio = {}

    def input(self, number):
        return next((i for i in self.inputs if i["number"] == number), None)

    def lamps(self):
        """Button lamps. An unknown value is None, never 'off'."""
        numbers = [i["number"] for i in self.inputs if i["number"] is not None]

        def lamp(which):
            return {str(n): None if which is None else n == which for n in numbers}

        return {
            "program": lamp(self.active),
            "preview": lamp(self.preview),
            "overlay": {str(n): v for n, v in sorted(self.overlays.items())},
            "recording": self.flags.get("recording"),
            "fadeToBlack": self.flags.get("fadeToBlack"),
        }

    def as_dict(self):
        return {"version": self.version, "edition": self.edition,
                "inputs": self.inputs, "overlays": self.overlays,
                "preview": self.preview, "active": self.active,
                "transitions": self.transitions, "audio": self.audio,
                **self.flags}


class Reader:
    """Reads the document and records each departure from the documentation.

    level "error":   contradicts vMix's published documentation
    level "warning": departs only from what real vMix output is seen to contain
    """

    def __init__(self):
        self.findings = []

    def add(self, path, expected, found, level="error"):
        self.findings.append(
            {"level": level, "path": path, "expected": expected, "found": found})

    def child(self, parent, path, name, level="error"):
        same = parent.findall(name)
        if len(same) > 1:
            self.add(f"{path}/{name}", "one element", f"{len(same)} elements")
        if same:
            return same[0]
        near = [c.tag for c in parent if c.tag.lower() == name.lower()]
        self.add(f"{path}/{name}", f"element <{name}>",
                 f"<{near[0]}> (different case)" if near else "missing", level)
        return None

    def attr(self, node, path, name, level="error"):
        value = node.get(name)
        if value is None:
            near = [a for a in node.attrib if a.lower() == name.lower()]
            self.add(f"{path}/@{name}", f"attribute {name}",
                     f"{near[0]} (different case)" if near else "missing", level)
        return value

    def boolean(self, value, path):
        if value in ("True", "False"):
            return value == "True"
        if value is not None:
            self.add(path, "True or False", repr(value))
        return None

    def integer(self, value, path, what="a whole number"):
        if value is not None and INTEGER.fullmatch(value):
            return int(value)
        if value is not None:
            self.add(path, what, repr(value))
        return None

    def number(self, value, path, low, high, level):
        if value is None:
            return None
        if not DECIMAL.fullmatch(value):
            self.add(path, "a decimal number with '.'", repr(value))
            return None
        result = float(value)
        if not low <= result <= high:
            self.add(path, f"{low} to {high}", repr(value), level)
        return result

    def text(self, node):
        return None if node is None else (node.text or "").strip()

    def read(self, body):
        """Return a State, or None when this is not a vMix document at all."""
        try:
            root = ET.fromstring(body)
        except (ET.ParseError, ValueError, LookupError) as exc:
            start = body[:80].decode("utf-8", "replace")
            self.add("(document)", "well-formed XML",
                     f"{exc}; body starts {start!r}" if body else "empty body")
            return None
        if root.tag != "vmix":
            self.add("(root)", "element <vmix>", f"<{root.tag}>")
            return None

        state = State()
        state.version = self.text(self.child(root, "vmix", "version"))
        if state.version is not None and not VERSION.fullmatch(state.version):
            self.add("vmix/version", "a dotted version such as 11.0.0.16",
                     repr(state.version))
        state.edition = self.text(self.child(root, "vmix", "edition", "warning"))
        if state.edition == "":
            self.add("vmix/edition", "an edition name", "empty", "warning")

        self.read_inputs(root, state)
        known = {i["number"] for i in state.inputs}
        self.read_overlays(root, state, known)
        for name in ("preview", "active"):
            path = f"vmix/{name}"
            value = self.integer(self.text(self.child(root, "vmix", name)), path,
                                 "an input number")
            if value is not None and value not in known:
                self.add(path, "the number of a listed input", repr(str(value)))
            setattr(state, name, value)
        self.read_transitions(root, state)
        for name in ("fadeToBlack", "recording", "external", "streaming",
                     "playList", "multiCorder", "fullscreen"):
            level = "warning" if name == "fullscreen" else "error"
            node = self.child(root, "vmix", name, level)
            state.flags[name] = self.boolean(self.text(node), f"vmix/{name}")
        self.read_audio(root, state)
        return state

    def read_inputs(self, root, state):
        holder = self.child(root, "vmix", "inputs")
        keys = {}
        for at, node in enumerate(holder.findall("input") if holder is not None else [], 1):
            path = f"vmix/inputs/input[{at}]"
            item = {name: self.attr(node, path, name)
                    for name in ("key", "number", "type", "title", "state",
                                 "position", "duration", "loop")}
            key = item["key"]
            if key is not None:
                if not GUID.fullmatch(key):
                    self.add(f"{path}/@key", "a GUID", repr(key))
                if key.lower() in keys:
                    self.add(f"{path}/@key", "a key of its own",
                             f"same as input[{keys[key.lower()]}]")
                keys[key.lower()] = at
            item["number"] = self.integer(item["number"], f"{path}/@number")
            if item["number"] is not None and item["number"] != at:
                self.add(f"{path}/@number", f"{at} (numbers start from 1, in order)",
                         repr(str(item["number"])))
            if item["type"] == "":
                self.add(f"{path}/@type", "an input type", "empty")
            if item["state"] not in (None, "Paused", "Running", "Completed"):
                self.add(f"{path}/@state", "Paused, Running or Completed",
                         repr(item["state"]), "warning")
            for name in ("position", "duration"):
                item[name] = self.integer(item[name], f"{path}/@{name}",
                                          "whole milliseconds")
            item["loop"] = self.boolean(item["loop"], f"{path}/@loop")
            if "muted" in node.attrib:
                item["muted"] = self.boolean(node.get("muted"), f"{path}/@muted")
            own = (node.text or "").strip()
            if item["title"] is not None and own != item["title"].strip():
                self.add(f"{path}/text()", f"the title {item['title']!r}",
                         repr(own), "warning")
            item["text"] = []
            for n, field in enumerate(node.findall("text"), 1):
                where = f"{path}/text[{n}]"
                item["text"].append({
                    "index": self.integer(self.attr(field, where, "index"),
                                          f"{where}/@index"),
                    "name": self.attr(field, where, "name"),
                    "value": field.text or ""})
            for n, layer in enumerate(node.findall("overlay"), 1):
                where = f"{path}/overlay[{n}]"
                self.integer(self.attr(layer, where, "index"), f"{where}/@index")
                self.attr(layer, where, "key")
            state.inputs.append(item)

    def read_overlays(self, root, state, known):
        holder = self.child(root, "vmix", "overlays")
        if holder is None:
            return
        for at, node in enumerate(holder.findall("overlay"), 1):
            path = f"vmix/overlays/overlay[{at}]"
            number = self.integer(self.attr(node, path, "number"), f"{path}/@number")
            if number is None:
                continue
            if number in state.overlays:
                self.add(f"{path}/@number", "a number of its own",
                         f"{number} appears twice")
            content = (node.text or "").strip()
            if content == "":
                state.overlays[number] = 0
                continue
            shown = self.integer(content, path, "empty or an input number")
            if shown is not None and shown not in known:
                self.add(path, "empty or the number of a listed input", repr(content))
            state.overlays[number] = shown
        for number in range(1, 9):
            if number not in state.overlays:
                self.add(f"vmix/overlays/overlay[@number='{number}']",
                         f"element <overlay number=\"{number}\">", "missing",
                         "error" if number <= 6 else "warning")

    def read_transitions(self, root, state):
        holder = self.child(root, "vmix", "transitions")
        if holder is None:
            return
        for at, node in enumerate(holder.findall("transition"), 1):
            path = f"vmix/transitions/transition[{at}]"
            state.transitions.append({
                "number": self.integer(self.attr(node, path, "number"), f"{path}/@number"),
                "effect": self.attr(node, path, "effect"),
                "duration": self.integer(self.attr(node, path, "duration"),
                                         f"{path}/@duration", "whole milliseconds")})
        numbers = [t["number"] for t in state.transitions]
        if numbers != [1, 2, 3, 4]:
            self.add("vmix/transitions", "transitions numbered 1, 2, 3, 4", str(numbers))

    def read_audio(self, root, state):
        holder = self.child(root, "vmix", "audio", "warning")
        if holder is None:
            return
        self.child(holder, "vmix/audio", "master", "warning")
        for node in holder:
            path = f"vmix/audio/{node.tag}"
            if node.tag != "master" and not re.fullmatch("bus[A-G]", node.tag):
                self.add(path, "master or busA to busG", f"<{node.tag}>", "warning")
                continue
            bus = {"volume": self.number(self.attr(node, path, "volume", "warning"),
                                         f"{path}/@volume", 0, 100, "error"),
                   "muted": self.boolean(self.attr(node, path, "muted", "warning"),
                                         f"{path}/@muted")}
            for name in ("meterF1", "meterF2"):
                bus[name] = self.number(self.attr(node, path, name, "warning"),
                                        f"{path}/@{name}", 0, 1, "warning")
            state.audio[node.tag] = bus


def show(finding):
    return (f"{finding['level']}: {finding['path']}: expected "
            f"{finding['expected']}, found {finding['found']}")


class Panel:
    """Polls the state document and remembers what was wrong with it."""

    def __init__(self, client):
        self.client = client
        self.state = None       # last good document
        self.reply = None       # last HTTP exchange
        self.problem = None     # why the last poll gave no state
        self.findings = {}      # every distinct finding so far
        self.documents = 0

    def poll(self):
        """One poll. Returns the new State, or None with `problem` set."""
        reply = self.reply = self.client.state()
        self.problem = None
        if reply.error or reply.status != 200:
            self.problem = ("REFUSED " if reply.refused else "") + reply.describe()
            return None
        reader = Reader()
        kind = reply.headers.get("content-type", "")
        if "xml" not in kind.lower():
            reader.add("(Content-Type)", "an XML media type", repr(kind), "warning")
        state = reader.read(reply.body)
        self.documents += 1
        for finding in reader.findings:
            self.findings.setdefault(show(finding), finding)
        if state is None:
            self.problem = show(reader.findings[-1])
            return None
        self.state = state
        return state

    def errors(self):
        return [f for f in self.findings.values() if f["level"] == "error"]


# --------------------------------------------------------------------- poll

def lit(lamps):
    def on(table):
        return ",".join(n for n, v in table.items() if v) or (
            "?" if None in table.values() else "-")

    overlay = " ".join(f"{n}:{'?' if v is None else v}"
                       for n, v in lamps["overlay"].items() if v != 0)
    word = {True: "ON", False: "off", None: "?"}
    return (f"program {on(lamps['program'])}  preview {on(lamps['preview'])}  "
            f"overlay {overlay or '-'}  recording {word[lamps['recording']]}  "
            f"ftb {word[lamps['fadeToBlack']]}")


def run_poll(client, options):
    panel = Panel(client)
    interval = options.interval / 1000
    start = time.monotonic()
    end = None if options.seconds is None else start + options.seconds
    due, polls, bad, refused, late = start, 0, 0, 0, 0
    times, lamps, problem, seen = [], None, None, 0

    def event(name, text, **data):
        at = round(time.monotonic() - start, 3)
        if options.json:
            print(json.dumps({"event": name, "t": at, **data}), flush=True)
        else:
            print(f"{at:8.3f}  {text}", flush=True)

    try:
        while end is None or end - due > 1e-6:    # tolerate float rounding
            time.sleep(max(0, due - time.monotonic()))
            state = panel.poll()
            polls += 1
            for finding in list(panel.findings.values())[seen:]:
                event("finding", show(finding), **finding)
            seen = len(panel.findings)
            if state is None:
                bad += 1
                refused += panel.reply.refused
                if panel.problem != problem:
                    event("poll-failed", f"{panel.problem} (lamps are stale)",
                          problem=panel.problem, status=panel.reply.status, stale=True)
            else:
                times.append(panel.reply.ms)
                now = state.lamps()
                if now != lamps or problem:
                    lamps = now
                    event("lamps", lit(now), lamps=now, state=state.as_dict())
            problem = panel.problem
            # Never overlap polls: slots missed during a slow answer are dropped.
            due += interval
            now = time.monotonic()
            if due < now:
                missed = int((now - due) / interval) + 1
                late += missed
                due += missed * interval
    except KeyboardInterrupt:
        pass
    summary = {"polls": polls, "failed": bad, "refused": refused, "missed": late,
               "errors": len(panel.errors()),
               "warnings": len(panel.findings) - len(panel.errors())}
    text = (f"{polls} polls, {bad} failed ({refused} refused), {late} slots missed, "
            f"{summary['errors']} errors and {summary['warnings']} warnings "
            f"in the document")
    if times:
        summary["ms"] = {"min": round(min(times), 1), "max": round(max(times), 1),
                         "median": round(statistics.median(times), 1)}
        text += (f"; answer time min {min(times):.1f} / median "
                 f"{statistics.median(times):.1f} / max {max(times):.1f} ms")
    event("summary", text, **summary)
    if bad > refused or panel.errors() or not polls:
        return 1
    return 3 if refused else 0


# --------------------------------------------------------------------- send

def run_send(client, options):
    reply = client.function(options.function, options.input, options.value,
                            options.duration, options.selected_name,
                            options.selected_index)
    word = ("REFUSED" if reply.refused else
            "OK" if reply.status == 200 and not reply.error else "FAIL")
    if options.json:
        print(json.dumps({"result": word, "request": reply.url,
                          "status": reply.status, "reason": reply.reason,
                          "body": reply.text(2000), "error": reply.error,
                          "ms": round(reply.ms, 1)}))
    else:
        print(f"{word}  GET {reply.url}  ->  {reply.describe()}  ({reply.ms:.0f} ms)")
    return {"OK": 0, "FAIL": 1, "REFUSED": 3}[word]


# ----------------------------------------------------------------- selftest

class Outcome(Exception):
    """Ends a step with a result other than PASS."""

    def __init__(self, result, reason):
        super().__init__(reason)
        self.result = result
        self.reason = reason


class SelfTest:
    FADE_MS = 600

    def __init__(self, client, options):
        self.client = client
        self.panel = Panel(client)
        self.interval = options.interval / 1000
        self.limit = options.wait / 1000
        self.strict = options.strict
        self.json = options.json
        self.steps = []
        self.before = None
        self.overlay = None         # (channel, input number) we switched on
        self.changed_text = None    # (input number, selector, original value)

    # -- helpers

    def step(self, name, action):
        try:
            result, reason = "PASS", action()
        except Outcome as end:
            result, reason = end.result, end.reason
        self.steps.append({"step": name, "result": result, "reason": reason})
        if not self.json:
            print(f"{result:<7} {name}: {reason}", flush=True)
        return result

    def fresh(self):
        """The current state, allowing for a passing failure of a single poll."""
        return self.wait({}, self.limit)[0]

    def wait(self, wanted, limit):
        """Poll until every wanted value is shown, or the limit passes."""
        start = time.monotonic()
        state = None
        while True:
            polled = time.monotonic()
            state = self.panel.poll()
            if state is not None:
                wrong = self.differs(state, wanted)
                if not wrong:
                    return state, (time.monotonic() - start) * 1000
                problem = "; ".join(wrong)
            else:
                problem = f"no state document: {self.panel.problem}"
                if self.panel.reply.refused:
                    raise Outcome("REFUSED", f"GET /api: {self.panel.reply.describe()}")
            if time.monotonic() - start >= limit:
                raise Outcome("FAIL", f"after {limit * 1000:.0f} ms: {problem}")
            time.sleep(max(0, polled + self.interval - time.monotonic()))

    @staticmethod
    def look(state, name):
        """Value of 'active', 'overlay 1', 'fadeToBlack' or ('text', input, at)."""
        if isinstance(name, tuple):
            item = state.input(name[1])
            fields = item["text"] if item else []
            return fields[name[2]]["value"] if name[2] < len(fields) else None
        if name.startswith("overlay "):
            return state.overlays.get(int(name.split()[1]))
        if name in ("active", "preview"):
            return getattr(state, name)
        return state.flags.get(name)

    @classmethod
    def differs(cls, state, wanted):
        def say(value):
            return "nothing readable" if value is None else repr(value)

        wrong = []
        for name, value in wanted.items():
            found = cls.look(state, name)
            if found != value:
                label = f"input {name[1]} text[{name[2] + 1}]" if isinstance(name, tuple) else name
                note = " (0 = empty)" if label.startswith("overlay") else ""
                wrong.append(f"expected {label} = {say(value)}, found {say(found)}{note}")
        return wrong

    def call(self, function, **parameters):
        """Send a function and insist on the documented 200."""
        reply = self.client.function(function, **parameters)
        if reply.refused:
            raise Outcome("REFUSED", f"GET {reply.url}: {reply.describe()}")
        if reply.error or reply.status != 200:
            raise Outcome("FAIL", f"GET {reply.url}: expected HTTP 200, found "
                                  f"{reply.describe()}")
        return reply

    def do(self, wanted, function, limit=None, **parameters):
        reply = self.call(function, **parameters)
        try:
            _, ms = self.wait(wanted, limit or self.limit)
        except Outcome as end:
            raise Outcome(end.result, f"GET {reply.url} answered 200, but "
                                      f"{end.reason}") from None
        return f"GET {reply.url} -> 200, shown {ms:.0f} ms after the answer"

    def snapshot(self, state):
        return {"active": state.active, "preview": state.preview,
                "fadeToBlack": state.flags.get("fadeToBlack"),
                "recording": state.flags.get("recording"),
                **{f"overlay {n}": v for n, v in state.overlays.items()}}

    # -- steps

    def check_document(self):
        state = self.fresh()
        self.before = state
        errors = self.panel.errors()
        if self.strict:
            errors = list(self.panel.findings.values())
        if errors:
            raise Outcome("FAIL", f"{len(errors)} departure(s) from the documentation: "
                          + " | ".join(show(f) for f in errors))
        warnings = len(self.panel.findings)
        return (f"version {state.version}, edition {state.edition}, "
                f"{len(state.inputs)} inputs, {warnings} warning(s)")

    def preview(self, chooser, how):
        """PreviewInput on an input that is not in preview yet, so that the
        state document has to change for the step to pass."""
        state = self.fresh()
        usable = [i for i in state.inputs if i["number"] and chooser(state, i)]
        if not usable:
            raise Outcome("SKIP", f"no input can be named unambiguously by {how}")
        idle = [i for i in usable if i["number"] not in (state.preview, state.active)]
        others = [i for i in usable if i["number"] != state.active]
        target = (idle or others or usable)[0]
        moved = ""
        if target["number"] == state.preview:
            away = next(i for i in state.inputs if i["number"] and i is not target)
            moved = ("first moved preview away: "
                     + self.do({"preview": away["number"]}, "PreviewInput",
                               input=away["number"]) + "; then ")
        done = self.do({"preview": target["number"]}, "PreviewInput",
                       input=target[how])
        return f"{moved}{done} (preview = {target['number']})"

    def ready(self):
        """A state in which swapping program and preview is visible."""
        state = self.fresh()
        if state.active is None or state.preview is None:
            raise Outcome("SKIP", "program or preview cannot be read from the document")
        if state.active == state.preview:
            other = next(i["number"] for i in state.inputs
                         if i["number"] and i["number"] != state.active)
            self.do({"preview": other}, "PreviewInput", input=other)
            state = self.panel.state
        return state

    def cut(self):
        state = self.ready()
        return self.do({"active": state.preview, "preview": state.active}, "Cut")

    def fade(self):
        state = self.ready()
        wanted = {"active": state.preview, "preview": state.active}
        sent = time.monotonic()
        text = self.do(wanted, "Fade", self.limit + self.FADE_MS / 1000,
                       duration=self.FADE_MS)
        # The document may change as the fade starts. Keep polling to its end,
        # both to see the result hold and so the next step does not land in it.
        while time.monotonic() - sent < self.FADE_MS / 1000 + self.interval:
            polled = time.monotonic()
            now = self.panel.poll()
            wrong = self.differs(now, wanted) if now else []
            if wrong:
                raise Outcome("FAIL", "shown, then lost during the fade: " + "; ".join(wrong))
            time.sleep(max(0, polled + self.interval - time.monotonic()))
        return text

    def overlay_in(self):
        state = self.fresh()
        free = [n for n, shown in sorted(state.overlays.items())
                if shown == 0 and 1 <= n <= 8]
        if not free:
            raise Outcome("SKIP", "no empty overlay channel in the document")
        item = next(i for i in state.inputs
                    if i["number"] and i["number"] != state.active)
        channel = free[0]
        self.overlay = (channel, item["number"])
        return self.do({f"overlay {channel}": item["number"]},
                       f"OverlayInput{channel}In", input=item["number"])

    def overlay_out(self):
        state = self.fresh()
        if self.overlay is None or state.overlays.get(self.overlay[0]) != self.overlay[1]:
            raise Outcome("SKIP", "the overlay did not come on")
        channel = self.overlay[0]
        text = self.do({f"overlay {channel}": 0}, f"OverlayInput{channel}Out")
        self.overlay = None
        return text

    def black(self, second):
        now = self.fresh().flags.get("fadeToBlack")
        start = self.before.flags.get("fadeToBlack")
        if now is None:
            raise Outcome("SKIP", "fadeToBlack cannot be read from the document")
        if second and now == start:
            raise Outcome("SKIP", "the first toggle had no effect to undo")
        return f"{now} -> {not now}: " + self.do({"fadeToBlack": not now}, "FadeToBlack")

    def set_text(self):
        state = self.fresh()
        found = next(((i, at, f) for i in state.inputs if i["number"]
                      for at, f in enumerate(i["text"])
                      if f["name"] or f["index"] is not None), None)
        if found is None:
            raise Outcome("SKIP", "no input with a <text> field")
        item, at, field = found
        pick = ({"selected_name": field["name"]} if field["name"]
                else {"selected_index": field["index"]})
        # Characters that go wrong when the query is not decoded properly.
        value = "Caf\u00e9 & Co + 50% #1 = <ok>?"
        if field["value"] == value:
            value += " again"
        self.changed_text = (item["number"], pick, at, field["value"])
        return self.do({("text", item["number"], at): value}, "SetText",
                       input=item["number"], value=value, **pick)

    def unknown(self, function, input, documented):
        before = self.snapshot(self.fresh())
        reply = self.client.function(function, input=input)
        told = f"GET {reply.url} -> {reply.describe()}"
        if reply.refused:
            raise Outcome("REFUSED", told)
        if reply.error:
            raise Outcome("FAIL", told)
        for _ in range(3):
            time.sleep(self.interval)
            wrong = self.differs(self.fresh(), before)
            if wrong:
                raise Outcome("FAIL", f"{told}; and the state changed: " + "; ".join(wrong))
        if reply.status == 500:
            return f"{told}; state unchanged"
        if documented:
            raise Outcome("FAIL", f"{told}; expected HTTP 500 for an error")
        if reply.status == 200:
            return f"{told}; state unchanged (the documentation leaves this case open)"
        raise Outcome("FAIL", f"{told}; the documentation knows only 200 and 500")

    def restore(self):
        state = self.fresh()
        done = []
        if self.changed_text:
            number, pick, at, value = self.changed_text
            wanted = {("text", number, at): value}
            if self.differs(state, wanted):
                self.do(wanted, "SetText", input=number, value=value, **pick)
                done.append("text")
        if self.overlay and state.overlays.get(self.overlay[0]) == self.overlay[1]:
            self.do({f"overlay {self.overlay[0]}": 0}, f"OverlayInput{self.overlay[0]}Out")
            done.append("overlay")
        start = self.before
        black = start.flags.get("fadeToBlack")
        if black is not None and state.flags.get("fadeToBlack") == (not black):
            self.do({"fadeToBlack": black}, "FadeToBlack")
            done.append("fade to black")
        if start.active and state.active != start.active:
            if state.preview != start.active:
                self.do({"preview": start.active}, "PreviewInput", input=start.active)
            self.do({"active": start.active}, "Cut")
            done.append("program")
            state = self.panel.state
        if start.preview and state.preview != start.preview:
            self.do({"preview": start.preview}, "PreviewInput", input=start.preview)
            done.append("preview")
        return "put back " + ", ".join(done) if done else "nothing left to put back"

    def check_later(self, known):
        new = [f for text, f in self.panel.findings.items()
               if text not in known and (self.strict or f["level"] == "error")]
        if new:
            raise Outcome("FAIL", f"{len(new)} further departure(s) seen: "
                          + " | ".join(show(f) for f in new))
        return f"{self.panel.documents} documents read, no further departures"

    # -- scenario

    def scenario(self):
        self.step("state document", self.check_document)
        if self.before is None:
            return
        known = set(self.panel.findings)
        count = sum(1 for i in self.before.inputs if i["number"])
        if count < 2:
            def too_few():
                raise Outcome("FAIL", f"the scenario needs two inputs, found {count}")
            self.step("two inputs", too_few)
            return

        def by_title(state, item):
            title = item["title"]
            same = [i for i in state.inputs if i["title"] == title]
            return bool(title) and len(same) == 1 and not re.fullmatch(r"-?\d+", title)

        def by_key(state, item):
            return bool(item["key"])

        steps = [
            ("preview by number", lambda: self.preview(lambda s, i: True, "number")),
            ("Cut", self.cut),
            ("Fade with duration", self.fade),
            ("overlay in", self.overlay_in),
            ("overlay out", self.overlay_out),
            ("FadeToBlack first toggle", lambda: self.black(False)),
            ("FadeToBlack second toggle", lambda: self.black(True)),
            ("input by title", lambda: self.preview(by_title, "title")),
            ("input by key", lambda: self.preview(by_key, "key")),
            ("SetText", self.set_text),
            ("unknown function",
             lambda: self.unknown("NoSuchFunctionAtAll", None, True)),
            ("unknown input",
             lambda: self.unknown("PreviewInput", "no such input at all", False)),
        ]
        try:
            for name, action in steps:
                self.step(name, action)
        finally:
            self.step("restore", self.restore)
        self.step("state document during the run", lambda: self.check_later(known))

    def run(self):
        stopped = False
        try:
            self.scenario()
        except KeyboardInterrupt:
            stopped = True
        count = {word: sum(s["result"] == word for s in self.steps)
                 for word in ("PASS", "FAIL", "REFUSED", "SKIP")}
        warnings = [f for f in self.panel.findings.values() if f["level"] == "warning"]
        if self.json:
            print(json.dumps({"steps": self.steps, "count": count, "interrupted": stopped,
                              "findings": list(self.panel.findings.values())}, indent=2))
        else:
            for finding in warnings:
                print("        " + show(finding))
            print(", ".join(f"{n} {word}" for word, n in count.items())
                  + (" (interrupted)" if stopped else ""))
        if count["FAIL"] or stopped:
            return 1
        return 3 if count["REFUSED"] else 0


# ------------------------------------------------------------- command line

def positive(text):
    value = float(text)
    if not 0 < value < float("inf"):
        raise argparse.ArgumentTypeError("must be greater than 0")
    return value


def whole(text):
    value = int(text)
    if value < 0:
        raise argparse.ArgumentTypeError("must not be negative")
    return value


def arguments(argv):
    parser = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("command", nargs="?", default="poll",
                        choices=("poll", "send", "selftest"))
    parser.add_argument("function", nargs="?", help="function name, for send")
    parser.add_argument("--url", required=True, help="http://HOST:PORT")
    parser.add_argument("--interval", type=positive, default=100, metavar="MS",
                        help="time between polls (default 100)")
    parser.add_argument("--seconds", type=positive, metavar="N",
                        help="stop polling after N seconds (poll only)")
    parser.add_argument("--user", help="HTTP Basic user")
    parser.add_argument("--password", help="HTTP Basic password")
    parser.add_argument("--header", action="append", default=[], metavar="'Name: value'")
    parser.add_argument("--json", action="store_true", help="machine-readable output")
    parser.add_argument("--timeout", type=positive, default=2000, metavar="MS",
                        help="limit for one HTTP answer (default 2000)")
    parser.add_argument("--wait", type=positive, default=3000, metavar="MS",
                        help="selftest: limit for a result to be shown (default 3000)")
    parser.add_argument("--strict", action="store_true",
                        help="selftest: warnings about the document also fail")
    parser.add_argument("--input", help="send: number, title or key")
    parser.add_argument("--value", help="send")
    parser.add_argument("--duration", type=whole, metavar="MS", help="send")
    parser.add_argument("--selected-name", help="send")
    parser.add_argument("--selected-index", help="send")
    options = parser.parse_intermixed_args(argv)
    if (options.command == "send") != (options.function is not None):
        parser.error("send needs a function name, and only send takes one")

    try:
        parts = urlsplit(options.url)
        good = (parts.scheme in ("http", "https") and parts.hostname
                and parts.port != 0 and not parts.query and not parts.fragment)
    except ValueError:
        good = False
    if not good:
        parser.error("--url must look like http://HOST:PORT")
    if parts.username is not None:
        parser.error("give credentials with --user and --password, not in --url")

    headers = {"User-Agent": "button-panel/1.0", "Accept": "*/*", "Connection": "close"}
    if options.user is not None or options.password is not None:
        pair = f"{options.user or ''}:{options.password or ''}".encode()
        headers["Authorization"] = "Basic " + base64.b64encode(pair).decode()
    for line in options.header:
        name, colon, value = line.partition(":")
        if not colon or not re.fullmatch(r"[!#$%&'*+.^_`|~0-9A-Za-z-]+", name) \
                or re.search(r"[\r\n]", value):
            parser.error(f"--header must look like 'Name: value', not {line!r}")
        for old in [h for h in headers if h.lower() == name.lower()]:
            del headers[old]
        headers[name] = value.strip()
    return options, headers


def main(argv=None):
    options, headers = arguments(argv)
    client = Client(options.url, headers, options.timeout / 1000)
    if options.command == "send":
        return run_send(client, options)
    if options.command == "selftest":
        return SelfTest(client, options).run()
    return run_poll(client, options)


if __name__ == "__main__":
    sys.exit(main())
