"""Real senders, a real server (mediamtx) and an impairing proxy for the url_*.sh scripts. Loopback only."""
import heapq, os, random, re, select, signal, socket, subprocess, threading, time

FF = ["ffmpeg", "-nostdin", "-v", "error", "-y"]


class Net:
    """What the network does right now: clean, loss1, loss5, jitter, reorder or blackout."""

    def __init__(self):
        self.mode = "clean"

    def loss(self):
        return {"loss1": 0.01, "loss5": 0.05}.get(self.mode, 0)

    def datagram(self):
        """Seconds one datagram waits and whether later ones may pass it; None when it is lost."""
        if self.mode == "blackout" or random.random() < self.loss():
            return None
        if self.mode == "jitter":
            return random.uniform(0, 0.06), False
        if self.mode == "reorder":
            return (0.03 if random.random() < 0.1 else 0.0), True
        return 0.0, False

    def segment(self, size):
        """TCP hides loss and order behind waiting: 200 ms for each lost packet of a write."""
        lost = sum(random.random() < self.loss() for _ in range(size // 1448 + 1))
        wait = 0.2 * lost
        if self.mode == "jitter":
            wait += random.uniform(0, 0.06)
        if self.mode == "reorder" and random.random() < 0.1:
            wait += 0.03
        return wait


def udp_socket(port=0):
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
    s.bind(("127.0.0.1", port))
    return s


class Datagrams(threading.Thread):
    """Forwards datagrams between sockets. `route(socket, source port)` names the way on: (socket, port)."""

    def __init__(self, net, route):
        super().__init__(daemon=True)
        self.net, self.route, self.socks, self.queue, self.last, self.n = net, route, [], [], {}, 0

    def run(self):
        while True:
            now = time.monotonic()
            wait = max(0, min(0.05, self.queue[0][0] - now)) if self.queue else 0.05
            for s in select.select(self.socks, [], [], wait)[0]:
                try:
                    data, src = s.recvfrom(65536)
                except OSError:
                    continue
                way, fate = self.route(s, src[1]), self.net.datagram()
                if way is None or fate is None:
                    continue
                due = time.monotonic() + fate[0]
                if not fate[1]:
                    due = self.last[way] = max(due, self.last.get(way, 0))
                self.n += 1
                heapq.heappush(self.queue, (due, self.n, way, data))
            now = time.monotonic()
            while self.queue and self.queue[0][0] <= now:
                _, _, (out, port), data = heapq.heappop(self.queue)
                try:
                    out.sendto(data, ("127.0.0.1", port))
                except OSError:
                    pass


def udp_proxy(net, listen, target):
    """Each caller gets a socket of its own towards `target`, as a NAT would do."""
    front, back, callers = udp_socket(listen), {}, {}

    def route(s, port):
        if s is front:
            if port not in back:
                back[port] = udp_socket()
                callers[back[port]] = port
                relay.socks.append(back[port])
            return back[port], target
        return front, callers[s]

    relay = Datagrams(net, route)
    relay.socks.append(front)
    relay.start()


def tcp_proxy(net, listen, target, rtp=False):
    """`rtp` also takes the media of RTSP over UDP through the proxy by rewriting its ports."""
    front = socket.create_server(("127.0.0.1", listen), backlog=64)

    def media(client, server_box):
        while True:
            a = udp_socket()
            p = a.getsockname()[1]
            if p % 2 == 0:
                try:
                    b = udp_socket(p + 1)
                    break
                except OSError:
                    pass
            a.close()

        def route(s, port):
            i = 0 if s is a else 1
            if port in client:
                return (s, server_box[i]) if server_box else None
            return s, client[i]

        relay = Datagrams(net, route)
        relay.socks += [a, b]
        relay.start()
        return p

    def pump(src, dst, down, state):
        due = 0
        try:
            while True:
                data = src.recv(65536)
                if not data:
                    break
                if rtp and not down:
                    m = re.search(rb"client_port=(\d+)-(\d+)", data)
                    if m:
                        ports, box = (int(m[1]), int(m[2])), []
                        p = media(ports, box)
                        state.append((ports, box, p))
                        data = data.replace(m[0], b"client_port=%d-%d" % (p, p + 1))
                if rtp and down:
                    m = re.search(rb"server_port=(\d+)-(\d+)", data)
                    if m:
                        ports, box, p = state[-1]
                        box += [int(m[1]), int(m[2])]
                        data = data.replace(m[0], b"server_port=%d-%d" % (p, p + 1))
                        data = data.replace(b"client_port=%d-%d" % (p, p + 1), b"client_port=%d-%d" % ports)
                due = max(due, time.monotonic() + net.segment(len(data)))
                time.sleep(max(0, due - time.monotonic()))
                while net.mode == "blackout":
                    time.sleep(0.02)
                dst.sendall(data)
        except OSError:
            pass
        for s in (src, dst):
            try:
                s.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass

    def serve():
        while True:
            c, _ = front.accept()
            while net.mode == "blackout":
                time.sleep(0.02)
            try:
                u = socket.create_connection(("127.0.0.1", target), 5)
                u.settimeout(None)
            except OSError:
                c.close()
                continue
            state = []
            for args in ((c, u, False, state), (u, c, True, state)):
                threading.Thread(target=pump, args=args, daemon=True).start()

    threading.Thread(target=serve, daemon=True).start()


class Sender(threading.Thread):
    """An encoder that somebody restarts whenever it ends, unless it is held down."""

    def __init__(self, args, log):
        super().__init__(daemon=True)
        self.args, self.log, self.up, self.child, self.done = args, log, True, None, False
        self.start()

    def run(self):
        while not self.done:
            if self.up:
                self.child = subprocess.Popen(self.args, stdout=subprocess.DEVNULL, stderr=self.log)
                self.child.wait()
            time.sleep(0.2)

    def signal(self, number):
        try:
            self.child.send_signal(number)
        except (AttributeError, ProcessLookupError):
            pass

    def hold(self, down):
        self.up = not down
        if down:
            self.signal(signal.SIGKILL)

    def stop(self):
        self.done = True
        self.signal(signal.SIGCONT)
        self.signal(signal.SIGKILL)


def beep_flash(path, seconds):
    """A white picture and a beep for the first 100 ms of every second."""
    subprocess.run(FF + ["-f", "lavfi", "-i", f"color=black:s=160x90:r=30:d={seconds},drawbox=c=white:t=fill:enable='lt(mod(n,30),3)'",
        "-f", "lavfi", "-i", f"aevalsrc='0.8*sin(2*PI*1000*t)*lt(mod(t,1),0.1)':s=48000:d={seconds}",
        "-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-g", "30", "-pix_fmt", "yuv420p", "-c:a", "aac", "-ac", "2", path], check=True)


def server(work, config):
    """mediamtx with this configuration. Another one on the same port is not taken for it."""
    port = int(re.search(r"^rtspAddress: .*:(\d+)$", config, re.M)[1])
    with open(f"{work}/mtx.yml", "w") as f:
        f.write(config)
    log = open(f"{work}/mtx.log", "w")
    child = subprocess.Popen([f"{work}/mediamtx/mediamtx", f"{work}/mtx.yml"], stdout=log, stderr=log)
    for _ in range(100):
        try:
            socket.create_connection(("127.0.0.1", port), 0.2).close()
            time.sleep(0.3)  # One that finds a port taken ends by itself.
            if child.poll() is None:
                return child
            break
        except OSError:
            time.sleep(0.1)
    raise SystemExit("mediamtx did not start: " + open(f"{work}/mtx.log").read()[-400:])


def family(pid):
    """The process and its children."""
    out = [pid]
    for name in os.listdir("/proc"):
        if name.isdigit():
            try:
                if int(open(f"/proc/{name}/stat").read().rsplit(")", 1)[1].split()[1]) == pid:
                    out.append(int(name))
            except (OSError, IndexError):
                pass
    return out


def resident_kib(pid):
    total = 0
    for p in family(pid):
        try:
            m = re.search(r"VmRSS:\s+(\d+)", open(f"/proc/{p}/status").read())
            total += int(m[1]) if m else 0
        except OSError:
            pass
    return total
