"""A line to the daemon on this computer that can stand still, without root and without the kernel's netem.

What comes while it stands still waits in the sockets of this computer and goes on all at once, as after a stall of a real
network. TCP: only what is on its way waits. A real sender also doubts the line and sends again, so there a stall of the
same length lasts longer for a guest over HTTPS."""
import json, os, select, socket, subprocess, threading, time


def voices(studio):
    """What an agent reads of every guest's voice, by guest."""
    done = subprocess.run([os.environ["FM_BIN"] + "/freemix-cli", "agent", "call", "guests.voices", "{}", "--control", "127.0.0.1:%d" % studio.control],
                          stdin=subprocess.DEVNULL, capture_output=True, text=True, timeout=40, env=dict(studio.env, FREEMIX_CONTROL_TOKEN=studio.keys["OPERATOR"]))
    if done.returncode:
        raise OSError("freemix-cli agent call guests.voices: " + (done.stderr or done.stdout)[-500:])
    answer = json.loads(done.stdout)
    return {int(row["guest"]): row for row in answer.get("data", answer)["voices"]}


def breaks(studio):
    """How often the voice of each guest broke, as an agent reads it."""
    rows = voices(studio).values()
    if any(row["breaks"] is None for row in rows):
        raise OSError("the daemon does not count the breaks: %s" % rows)
    return {int(row["guest"]): row["breaks"] for row in rows}


class HeldLine(threading.Thread):
    def __init__(self, port, udp=False):
        super().__init__(daemon=True)
        self.to, self.udp = ("127.0.0.1", port), udp
        self.near = socket.socket(socket.AF_INET, socket.SOCK_DGRAM if udp else socket.SOCK_STREAM)
        self.near.bind(("127.0.0.1", 0))
        if udp:
            self.near.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1 << 20)
        else:
            self.near.listen(64)
        self.port = self.near.getsockname()[1]
        self.ways = {}      # a socket here -> where what it gets goes: a socket, or an address behind `near`
        self.far = {}       # over UDP: who sent -> the socket that speaks for them
        self.on, self.ask, self.still = True, 0.0, threading.Event()
        self.held, self.carried = [], 0     # when it stood still, in the clock of time.time(); bytes
        self.start()

    def hold(self, ms):
        """Stands still for `ms` and says from when to when it did."""
        self.still.clear()
        self.ask = ms / 1000
        if not self.still.wait(ms / 1000 + 5):
            raise OSError("the line did not stand still")
        return self.held[-1]

    def run(self):
        while self.on:
            if self.ask:
                begin = time.time()
                time.sleep(self.ask)
                self.ask = 0.0
                self.held.append((begin, time.time()))
                self.still.set()
            for s in select.select([self.near, *self.ways], [], [], 0.002)[0]:
                # An end that is gone took its other end along in this very turn.
                if s is self.near or s in self.ways:
                    try:
                        self.carry(s)
                    except OSError:
                        self.drop(s)
        for s in [self.near, *self.ways]:
            s.close()

    def carry(self, s):
        if s is self.near and not self.udp:
            here, _ = s.accept()
            there = socket.create_connection(self.to, 5)
            for a, b in ((here, there), (there, here)):
                a.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
                self.ways[a] = b
            return
        if s is self.near:
            data, who = s.recvfrom(65535)
            if who not in self.far:
                there = self.far[who] = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                there.connect(self.to)
                self.ways[there] = who
            self.far[who].send(data)
        else:
            data = s.recv(65535)
            if self.udp:
                self.near.sendto(data, self.ways[s])
            elif data:
                self.ways[s].sendall(data)
            else:
                self.drop(s)
        self.carried += len(data)

    def drop(self, s):
        # Over UDP a refused packet ends nothing.
        if self.udp or s is self.near:
            return
        other = self.ways.pop(s, None)
        self.ways.pop(other, None)
        for end in (s, other):
            if end:
                end.close()

    def stop(self):
        self.on = False
        self.join(2)
