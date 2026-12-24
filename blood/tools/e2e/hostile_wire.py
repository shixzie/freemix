"""One session on the daemon's control port, spoken as a hostile client would: lines are sent as given."""
import json, socket, time

VERSION = None


def version(root="."):
    """The protocol this tree speaks, read from its source so that the script cannot fall behind."""
    global VERSION
    if VERSION is None:
        import re
        text = open(root + "/pkgs/protocol/version.blood", encoding="utf-8").read()
        VERSION = {k: int(re.search("PROTOCOL_%s: u16 = (\\d+)" % k.upper(), text)[1]) for k in ("major", "minor")}
    return VERSION


class Gone(Exception):
    """The daemon closed the connection."""


class Control:
    def __init__(self, port, token=None, role="Admin", client="Studio", timeout=10):
        self.s = socket.create_connection(("127.0.0.1", port), timeout=timeout)
        self.rest, self.count, self.unread = b"", 0, []
        if token is not None:
            self.raw(b"Bearer " + token.encode() + b"\n")
            self.hello = self.ask("Handshake", {"protocol": version(), "build": "hostile", "client_type": client, "desired_role": role, "resume_cursor": None})

    def raw(self, data):
        try:
            self.s.sendall(data)
        except OSError as error:
            raise Gone(str(error))

    def line(self, until):
        while b"\n" not in self.rest:
            left = until - time.monotonic()
            if left <= 0:
                raise TimeoutError("no answer")
            self.s.settimeout(left)
            try:
                part = self.s.recv(65536)
            except socket.timeout:
                raise TimeoutError("no answer")
            except OSError as error:
                raise Gone(str(error))
            if not part:
                raise Gone("closed")
            self.rest += part
        line, self.rest = self.rest.split(b"\n", 1)
        return json.loads(line)

    def ask(self, kind, body, wait=10):
        """Sends one message and returns the first server message that is no broadcast: (kind, body)."""
        self.raw(json.dumps({"Client": {"0": {kind: {"0": body}}}}, ensure_ascii=False).encode() + b"\n")
        return self.answer(wait)

    def answer(self, wait=10, skip=("Event", "Snapshot", "Heartbeat")):
        until = time.monotonic() + wait
        while True:
            message = self.line(until)
            if "Server" not in message:
                return "Other", message  # an answer that is no envelope, such as a refusal of the whole line
            message = message["Server"]["0"]
            kind = next(iter(message)) if isinstance(message, dict) else message
            if kind not in skip:
                return kind, message[kind]["0"] if isinstance(message, dict) and "0" in message[kind] else message

    def command(self, payload, key=None, wait=10, revision=None):
        self.count += 1
        name = "h%d" % self.count
        self.raw(json.dumps({"Client": {"0": {"Command": {"0": {"protocol": version(), "id": name, "idempotency_key": key or name, "expected_revision": revision,
                                                                 "deadline_ms": None, "payload": payload}}}}}, ensure_ascii=False).encode() + b"\n")
        until = time.monotonic() + wait
        while wait:
            kind, body = self.answer(max(0.01, until - time.monotonic()))
            if kind in ("Other", "Error") or name in json.dumps(body):  # a line that cannot be read is answered without its name
                return kind, body

    def told(self, wait):
        """Everything the server says within `wait` seconds."""
        out, until = [], time.monotonic() + wait
        while True:
            try:
                out.append(self.answer(max(0.0, until - time.monotonic()), skip=("Heartbeat",)))
            except TimeoutError:
                return out

    def close(self):
        self.s.close()
