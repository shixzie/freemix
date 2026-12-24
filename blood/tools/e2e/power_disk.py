"""A disk whose power can be cut. Linux, root, /dev/fuse and loop devices.

A FUSE file system holds one image file. A loop device makes a block device of it, and ext4 lies on that.
Every write and every cache flush of the block device therefore comes by here. What was written since the
last flush may or may not be on the medium when the power goes: `cut` keeps any part of it, in any
combination, and a single write may stop at any sector. What was flushed is there.

It models the volatile cache of a drive that keeps its word about flushes. It does not model a drive that
lies about them, sectors that decay, or damage to data already flushed; and only ext4 was tried.
"""
import ctypes, errno, mmap, os, random, struct, subprocess, sys, threading, time

SIZE = 1 << 30  # memory is used only for what was written
MOUNT_FLAGS = 2 | 4  # no suid, no devices
libc = ctypes.CDLL(None, use_errno=True)


class Server:
    """Runs in a process of its own: whoever waits for this disk must not hold what answers it."""
    def __init__(self, folder):
        self.live, self.solid, self.waiting, self.power = mmap.mmap(-1, SIZE), mmap.mmap(-1, SIZE), [], "on"
        self.lock, self.held, self.writes, self.flushes, self.fuse = threading.Condition(), [], 0, 0, 0
        self.fd = os.open("/dev/fuse", os.O_RDWR)
        options = b"fd=%d,rootmode=40000,user_id=0,group_id=0,allow_other" % self.fd
        if libc.mount(b"powerdisk", folder.encode(), b"fuse", MOUNT_FLAGS, options): raise OSError(ctypes.get_errno(), "mount")

    def attr(self, node):
        size, mode = (0, 0o40755) if node == 1 else (SIZE, 0o100600)
        return struct.pack("<6Q10I", node, size, size // 512, 0, 0, 0, 0, 0, 0, mode, 1, 0, 0, 0, 4096, 0)

    def answer(self, unique, body=b"", error=0):
        try: os.write(self.fd, struct.pack("<IiQ", 16 + len(body), -error, unique) + body)
        except OSError: pass

    def serve(self):
        while True:
            try: got = os.read(self.fd, (1 << 20) + 8192)
            except OSError as e:
                if e.errno in (errno.EINTR, errno.ENOENT, errno.EAGAIN): continue
                return
            _, op, unique, node = struct.unpack_from("<IIQQ", got)
            if op in (2, 36, 42): continue
            with self.lock:
                if op in (16, 20) and self.fuse:
                    self.fuse -= 1
                    if not self.fuse: self.power = "off"
                if op in (15, 16, 20) and self.power == "off":
                    self.held.append(unique)
                    continue
                if op in (15, 16, 20) and self.power == "dead":
                    self.answer(unique, error=errno.EIO)
                    continue
                self.handle(op, unique, node, got[40:])

    def handle(self, op, unique, node, body):
        if op == 26:
            self.answer(unique, struct.pack("<4I2H2I2H8I", 7, 31, 1 << 20, 1 << 5 | 1 << 22, 64, 48, 1 << 20, 1, 256, 0, *[0] * 8))
        elif op == 1:
            if body.rstrip(b"\0") != b"image": return self.answer(unique, error=errno.ENOENT)
            self.answer(unique, struct.pack("<4Q2I", 2, 0, 3600, 3600, 0, 0) + self.attr(2))
        elif op in (3, 4): self.answer(unique, struct.pack("<Q2I", 3600, 0, 0) + self.attr(node))
        elif op in (14, 27): self.answer(unique, struct.pack("<Q2I", 1, 0, 0))
        elif op == 15:
            _, at, size = struct.unpack_from("<QQI", body)
            self.answer(unique, bytes(self.live[at:at + size]))
        elif op == 16:
            _, at, size = struct.unpack_from("<QQI", body)
            data = body[40:40 + size]
            self.live[at:at + size] = data
            self.waiting.append((at, data))
            self.writes += 1
            self.answer(unique, struct.pack("<2I", size, 0))
        elif op == 20:
            # Every write answered before this flush was asked for is on the medium now.
            for at, data in self.waiting: self.solid[at:at + len(data)] = data
            self.waiting, self.flushes = [], self.flushes + 1
            self.answer(unique)
        elif op == 17: self.answer(unique, struct.pack("<5Q4I6I", SIZE // 4096, 0, 0, 2, 0, 4096, 255, 4096, 0, *[0] * 6))
        elif op in (18, 25, 29): self.answer(unique)
        elif op == 43: self.answer(unique, error=errno.EOPNOTSUPP)
        else: self.answer(unique, error=errno.ENOSYS)

    def cut(self, seed):
        """What the medium holds. Kinds of luck: nothing of the cache, all of it, some, and only the newest."""
        pick = random.Random(seed)
        kind, kept, torn = pick.choice(["none", "all", "some", "some", "some", "newest"]), 0, 0
        for i, (at, data) in enumerate(self.waiting):
            if kind == "none" or (kind == "newest" and i < len(self.waiting) // 2): continue
            if kind == "some":
                luck = pick.random()
                if luck < 0.4: continue
                if luck < 0.7:
                    sectors = len(data) // 512
                    if pick.random() < 0.5: data = data[:512 * pick.randrange(0, sectors + 1)]
                    else:
                        for k in range(sectors):
                            if pick.random() < 0.5: self.solid[at + k * 512:at + k * 512 + 512] = data[k * 512:k * 512 + 512]
                        torn += 1
                        continue
                    torn += 1
            self.solid[at:at + len(data)] = data
            kept += 1
        out = "%s %d %d %d %d %d" % (kind, len(self.waiting), kept, torn, self.writes, self.flushes)
        # Both are the same wherever nothing waited.
        for at, data in self.waiting: self.live[at:at + len(data)] = self.solid[at:at + len(data)]
        self.waiting, self.writes, self.flushes = [], 0, 0
        return out

    def told(self, word, *more):
        with self.lock:
            if word == "off": self.power, self.fuse = "off", 0
            elif word == "after": self.fuse = int(more[0])
            elif word == "power": return self.power
            elif word == "dead":
                self.power = "dead"
                for unique in self.held: self.answer(unique, error=errno.EIO)
                self.held = []
            elif word == "on":
                line = self.cut(int(more[0]))
                self.power = "on"
                return line
            return word


class Disk:
    """The judge's side. `folder` is where the ext4 file system is mounted, before and after each cut."""
    def __init__(self, at):
        self.below, self.folder = at + "/below", at + "/disk"
        for f in (self.below, self.folder): os.makedirs(f)
        self.server = subprocess.Popen([sys.executable, "-B", os.path.abspath(__file__), "serve", self.below], stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        if self.server.stdout.readline().strip() != "ready": raise RuntimeError("the disk does not start")
        subprocess.run(["mkfs.ext4", "-q", "-F", "-E", "nodiscard", self.below + "/image"], check=True)
        self.lost, self.cuts, self.waiting, self.caught, self.torn, self.kinds = 0, 0, 0, 0, 0, {}
        self.attach()

    def tell(self, *words):
        self.server.stdin.write(" ".join(map(str, words)) + "\n")
        self.server.stdin.flush()
        return self.server.stdout.readline().strip()

    def attach(self):
        self.loop = subprocess.run(["losetup", "-f", "--show", self.below + "/image"], check=True, capture_output=True, text=True).stdout.strip()
        # Short commits, so that a cut often falls into the middle of one.
        subprocess.run(["mount", "-t", "ext4", "-o", "commit=1", self.loop, self.folder], check=True)

    def off(self): self.tell("off")

    def off_after(self, count, seconds):
        """The power goes with that many more writes and flushes, before the last of them is done."""
        self.tell("after", count)
        end = time.monotonic() + seconds
        while self.tell("power") == "on" and time.monotonic() < end: time.sleep(0.001)
        self.off()

    def dead(self): self.tell("dead")

    def on(self, seed):
        """After everybody who used the disk is gone."""
        for _ in range(200):
            self.free()
            if subprocess.run(["umount", self.folder], capture_output=True).returncode == 0: break
            time.sleep(0.05)
        else: raise RuntimeError("somebody still uses the disk")
        subprocess.run(["losetup", "-d", self.loop], check=True)
        for _ in range(200):
            if self.loop not in subprocess.run(["losetup", "-l", "-n", "-O", "NAME"], capture_output=True, text=True).stdout.split(): break
            time.sleep(0.02)
        kind, waiting, kept, torn, _, _ = self.tell("on", seed).split()
        self.caught, self.torn = self.caught + (int(waiting) > 0), self.torn + int(torn)
        self.cuts, self.waiting = self.cuts + 1, self.waiting + int(waiting)
        self.lost += int(waiting) - int(kept)
        self.kinds[kind] = self.kinds.get(kind, 0) + 1
        self.attach()

    def free(self):
        """Encoders of a killed daemon."""
        for pid in filter(str.isdigit, os.listdir("/proc")):
            try: used = [os.readlink("/proc/%s/fd/%s" % (pid, f)) for f in os.listdir("/proc/%s/fd" % pid)] + [os.readlink("/proc/%s/cwd" % pid)]
            except OSError: continue
            if int(pid) != os.getpid() and any(u.startswith(self.folder + "/") for u in used): os.kill(int(pid), 9)

    def close(self):
        subprocess.run(["umount", "-l", self.folder])
        subprocess.run(["losetup", "-d", self.loop])
        subprocess.run(["umount", "-l", self.below])
        self.server.kill()
        self.server.wait()

    def __str__(self): return "%d cuts %s; in %d of them the cache held writes: %d, of which %d were lost and %d torn" % (self.cuts, self.kinds, self.caught, self.waiting, self.lost, self.torn)


WRITER = """
import os, sys
path, careful = sys.argv[1], sys.argv[2] == "yes"
fd = os.open(path, os.O_CREAT | os.O_WRONLY | os.O_APPEND)
d = os.open(os.path.dirname(path), os.O_RDONLY)
if careful: os.fsync(d)
n = int(sys.argv[3])
while True:
    n += 1
    os.write(fd, b"%d\\n" % n)
    if careful: os.fsync(fd)
    print(n, flush=True)
"""


def writer_loses(at, careful, cuts):
    """How often an acknowledged line was gone after the cut."""
    disk, lost, last = Disk(at), 0, 0
    try:
        for k in range(cuts):
            path = disk.folder + "/lines"
            p = subprocess.Popen([sys.executable, "-c", WRITER, path, "yes" if careful else "no", str(last)], stdout=subprocess.PIPE)
            seen = []
            t = threading.Thread(target=lambda: [seen.append(int(l)) for l in p.stdout if l.endswith(b"\n")])
            t.start()
            time.sleep(random.Random(k).uniform(0.1, 0.5))
            disk.off()
            p.send_signal(9)
            disk.dead()
            p.wait()
            t.join()
            disk.on(k)
            there = []
            if os.path.exists(path):
                with open(path, "rb") as f: there = [int(l) for l in f.read().split(b"\n")[:-1] if l.isdigit()]
            if seen and seen[-1] not in there: lost += 1
            last = max([last, *seen, *there])
        print("   %s writer: acknowledged lines gone after %d of %d cuts (%s)" % ("a careful" if careful else "a careless", lost, cuts, disk), flush=True)
    finally: disk.close()
    return lost


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        server = Server(sys.argv[2])
        threading.Thread(target=server.serve, daemon=True).start()
        print("ready", flush=True)
        for line in sys.stdin: print(server.told(*line.split()), flush=True)
    else:
        work = sys.argv[2]
        good, bad = writer_loses(work + "/careful", True, 25), writer_loses(work + "/careless", False, 25)
        # A disk that loses nothing for the careless writer proves nothing for the daemon.
        sys.exit(0 if good == 0 and bad >= 10 else 1)
