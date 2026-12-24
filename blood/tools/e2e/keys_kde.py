# The operator of a headless KDE desktop for keys_kde.sh: a pointer and a keyboard over KWin's own fake-input protocol, spoken
# directly to its Wayland socket. usage: keys_kde.py press CODE...
# CODE is a Linux key code; the codes are pressed together, in order. KWin allows it with KWIN_WAYLAND_NO_PERMISSION_CHECKS=1.
import os, socket, struct, sys, time


class Wayland:
    def __init__(self):
        self.s = socket.socket(socket.AF_UNIX); self.s.connect(os.path.join(os.environ["XDG_RUNTIME_DIR"], os.environ["WAYLAND_DISPLAY"]))
        self.next, self.held, self.names = 2, b"", {}
        self.registry = self.new(); self.send(1, 1, struct.pack("<I", self.registry)); self.sync()

    def new(self): self.next += 1; return self.next - 1

    def send(self, thing, opcode, body=b""): self.s.sendall(struct.pack("<IHH", thing, opcode, 8 + len(body)) + body)

    def sync(self):
        done = self.new(); self.send(1, 0, struct.pack("<I", done))
        while True:
            while len(self.held) < 8 or len(self.held) < struct.unpack("<IHH", self.held[:8])[2]:
                more = self.s.recv(65536)
                if not more: sys.exit("the compositor closed the connection")
                self.held += more
            thing, opcode, size = struct.unpack("<IHH", self.held[:8]); body, self.held = self.held[8:size], self.held[size:]
            if thing == 1 and opcode == 0: sys.exit("the compositor refused: %r" % body[12:])
            if thing == self.registry and opcode == 0:
                name, length = struct.unpack("<II", body[:8]); pad = (length + 3) // 4 * 4
                self.names[body[8:7 + length].decode()] = (name, struct.unpack("<I", body[8 + pad:12 + pad])[0])
            if thing == done: return

    def bind(self, what, most):
        if what not in self.names: sys.exit("KWin offers no " + what)
        name, version = self.names[what]; version = min(version, most); one = self.new(); text = what.encode() + b"\0"
        self.send(self.registry, 0, struct.pack("<II", name, len(text)) + text.ljust((len(text) + 3) // 4 * 4, b"\0") + struct.pack("<II", version, one))
        return one


w = Wayland()
fake = w.bind("org_kde_kwin_fake_input", 4)
word = lambda t: struct.pack("<I", len(t) + 1) + (t.encode() + b"\0").ljust((len(t) + 4) // 4 * 4, b"\0")
w.send(fake, 0, word("freemix") + word("test")); w.sync()
for state, order in ((1, sys.argv[2:]), (0, sys.argv[:1:-1])):
    for c in order: w.send(fake, 10, struct.pack("<II", int(c), state)); w.sync(); time.sleep(0.05)
time.sleep(0.3)
