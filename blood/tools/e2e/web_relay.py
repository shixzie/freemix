"""A bad network between a browser and the server, for machines whose kernel has no netem.

It relays TCP on the same port at another loopback address. A lost packet is what TCP makes of it: all that follows
waits for the retransmission. So this is a model of delay, loss, rate and silence, not the real thing.
"""
import queue, random, socket, threading, time

ADDRESS = "127.0.0.2"


class Relay:
    address = ADDRESS

    def __init__(self, port):
        self.port, self.count, self.lost = port, 0, 0
        self.rule(None)
        self.door = socket.create_server((ADDRESS, port), backlog=64)
        threading.Thread(target=self.accept, daemon=True).start()

    def rule(self, words):
        """`delay` one way in seconds, `loss` as a share, `rate` in bytes a second, or `silent`."""
        words = words or {}
        self.delay, self.loss, self.rate, self.silent = words.get("delay", 0), words.get("loss", 0), words.get("rate", 0), words.get("silent", False)

    def accept(self):
        while True:
            try:
                near, _ = self.door.accept()
            except OSError:
                return
            self.count += 1
            threading.Thread(target=self.join, args=(near,), daemon=True).start()

    def join(self, near):
        # The three-way handshake of a new connection.
        time.sleep(2 * self.delay)
        while self.silent:
            time.sleep(0.02)
        try:
            far = socket.create_connection(("127.0.0.1", self.port))
        except OSError:
            return near.close()
        for s in (near, far):
            s.setsockopt(socket.IPPROTO_TCP, socket.TCP_NODELAY, 1)
        for a, b in ((near, far), (far, near)):
            line = queue.Queue()
            threading.Thread(target=self.read, args=(a, line), daemon=True).start()
            threading.Thread(target=self.write, args=(b, line), daemon=True).start()

    def read(self, source, line):
        due = 0.0
        while True:
            try:
                data = source.recv(1400)
            except OSError:
                data = b""
            now = time.monotonic()
            due = max(due, now + self.delay)
            if self.rate:
                due += len(data) / self.rate
            if data and random.random() < self.loss:
                self.lost += 1
                due += 0.2 + 2 * self.delay
            line.put((due, data))
            if not data:
                return

    def write(self, target, line):
        while True:
            due, data = line.get()
            time.sleep(max(0, due - time.monotonic()))
            while self.silent:
                time.sleep(0.02)
            try:
                if not data:
                    return target.shutdown(socket.SHUT_RDWR)
                target.sendall(data)
            except OSError:
                return

    def stop(self):
        self.door.close()
