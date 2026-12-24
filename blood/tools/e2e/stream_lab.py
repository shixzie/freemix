"""Receivers of streams that are not FreeMix, and the reading of what they recorded. For stream_receivers.sh
and stream_failover.sh. Each receiver writes to its own directory; none tells the daemon anything it would
not tell another sender. Linux only."""
import glob, os, signal, socket, subprocess, sys, time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import soak_media as media

FF = ["ffmpeg", "-nostdin", "-hide_banner", "-v", "error", "-y"]
RUNNING = []
LAST_PORT = [21000 + os.getpid() * 37 % 7000]


def ports(n):
    """Ports free for TCP and UDP a moment ago, below the range the kernel takes for outgoing connections. None is given twice."""
    out, held = [], []
    while len(out) < n:
        LAST_PORT[0] += 1
        port = LAST_PORT[0]
        tcp, udp = socket.socket(), socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        try:
            tcp.bind(("127.0.0.1", port))
            udp.bind(("127.0.0.1", port))
            out.append(port)
        except OSError:
            pass
        held += [tcp, udp]
    for s in held:
        s.close()
    return out


def text(path):
    try:
        with open(path, errors="replace") as f:
            return f.read()
    except OSError:
        return ""


def wait(seconds, ready):
    end = time.time() + seconds
    while time.time() < end:
        if ready():
            return True
        time.sleep(0.05)
    return False


def listens(port):
    try:
        socket.create_connection(("127.0.0.1", port), 1).close()
        return True
    except OSError:
        return False


class Receiver:
    """One server or listener that can be killed, frozen and started again. `takes()` are its recordings, oldest first."""

    def __init__(self, name, work):
        self.name, self.dir, self.runs, self.p = name, "%s/%s" % (work, name), 0, None
        os.makedirs(self.dir)
        self.log = self.dir + "/log"

    def launch(self, args, out=None):
        self.runs += 1
        self.p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=out or open(self.log, "a"), stderr=open(self.log, "a"), start_new_session=True)
        RUNNING.append(self.p)

    def kill(self, how=signal.SIGKILL):
        if self.p and self.p.poll() is None:
            os.killpg(self.p.pid, how)
            self.p.wait()

    def freeze(self):
        os.killpg(self.p.pid, signal.SIGSTOP)

    def end(self):
        """Lets it close its files, and tells whether it did so by itself."""
        if self.p and self.p.poll() is None:
            os.killpg(self.p.pid, signal.SIGCONT)
            os.killpg(self.p.pid, signal.SIGINT)
            try:
                self.p.wait(15)
            except subprocess.TimeoutExpired:
                self.kill()

    def takes(self):
        found = [f for f in glob.glob(self.dir + "/**/*.*", recursive=True) if f.rsplit(".", 1)[1] in ("mp4", "flv", "ts", "mkv") and os.path.getsize(f) > 20_000]
        return sorted(found, key=lambda f: (os.path.getmtime(f), f))


class MediaMtx(Receiver):
    """RTMP, RTMPS and SRT. It takes only the keys and passphrases it was given."""

    def __init__(self, work, program, keys=(), srt=(), cert=None, name="mediamtx"):
        super().__init__(name, work)
        self.program, self.rtmp, self.rtmps, self.srt = program, *ports(3)
        paths = "".join('  "live/%s": {}\n' % k for k in keys) + "".join('  "%s": { srtPublishPassphrase: "%s" }\n' % x for x in srt)
        tls = "rtmpEncryption: optional\nrtmpsAddress: 127.0.0.1:%d\nrtmpServerKey: %s.key\nrtmpServerCert: %s.pem\n" % (self.rtmps, cert, cert) if cert else ""
        with open(self.dir + "/conf.yml", "w") as f:
            f.write("logLevel: info\nrtsp: no\nhls: no\nwebrtc: no\nmoq: no\nrtmp: yes\nrtmpAddress: 127.0.0.1:%d\nsrt: yes\nsrtAddress: 127.0.0.1:%d\n%s"
                    "pathDefaults:\n  record: yes\n  recordPath: %s/%%path/%%Y-%%m-%%d_%%H-%%M-%%S-%%f%%z\n  recordFormat: fmp4\n  recordPartDuration: 100ms\n"
                    "  recordSegmentDuration: 2h\n  recordDeleteAfter: 0s\npaths:\n%s" % (self.rtmp, self.srt, tls, self.dir, paths or "  none: {}\n"))

    def start(self):
        self.launch([self.program, self.dir + "/conf.yml"])
        if not wait(20, lambda: listens(self.rtmp)):
            raise RuntimeError("mediamtx does not listen: " + text(self.log)[-600:])
        return self


class Nginx(Receiver):
    """nginx-rtmp. It asks a web hook whether a key is good. RTMPS is nginx's own TLS in front."""

    def __init__(self, work, keys, cert=None, name="nginx"):
        super().__init__(name, work)
        self.rtmp, self.rtmps, hook = ports(3)
        front = "stream { server { listen 127.0.0.1:%d ssl; ssl_certificate %s.pem; ssl_certificate_key %s.key; proxy_pass 127.0.0.1:%d; } }\n" % (self.rtmps, cert, cert, self.rtmp) if cert else ""
        with open(self.dir + "/conf", "w") as f:
            f.write("user root;\nworker_processes 1;\ndaemon off;\npid %s/pid;\nerror_log %s warn;\nload_module /usr/lib/nginx/modules/ngx_rtmp_module.so;\n"
                    "load_module /usr/lib/nginx/modules/ngx_stream_module.so;\nevents { worker_connections 256; }\n%s"
                    "rtmp { server { listen 127.0.0.1:%d; notify_method get; application live { live on; record all; record_path %s; record_unique on; record_suffix .flv;\n"
                    "  on_publish http://127.0.0.1:%d/ask; } } }\nhttp { access_log off; server { listen 127.0.0.1:%d; location /ask {\n%s  return 403; } } }\n"
                    % (self.dir, self.log, front, self.rtmp, self.dir, hook, hook, "".join('  if ($arg_name = "%s") { return 204; }\n' % k for k in keys)))

    def start(self):
        self.launch(["nginx", "-p", self.dir, "-c", self.dir + "/conf"])
        if not wait(20, lambda: listens(self.rtmp)):
            raise RuntimeError("nginx does not listen: " + text(self.log)[-600:])
        return self


class SrtTransmit(Receiver):
    """libsrt's own tool as a listener. It takes one caller and writes what it is sent."""

    def __init__(self, work, word, name="srt-live-transmit"):
        super().__init__(name, work)
        self.word, (self.srt,) = word, ports(1)

    def start(self):
        self.launch(["srt-live-transmit", "-q", "srt://127.0.0.1:%d?mode=listener&transtype=live&passphrase=%s" % (self.srt, self.word), "file://con"],
                    open("%s/%d.ts" % (self.dir, self.runs + 1), "wb"))
        return self


class FfmpegListener(Receiver):
    """FFmpeg as an RTMP server or an SRT listener, copying what it is sent."""

    def __init__(self, work, key=None, word=None, name=None):
        super().__init__(name or ("ffmpeg-rtmp" if key else "ffmpeg-srt"), work)
        self.key, self.word, (self.port,) = key, word, ports(1)
        self.rtmp = self.srt = self.port

    def start(self):
        source = ["-listen", "1", "-i", "rtmp://127.0.0.1:%d/live/%s" % (self.port, self.key)] if self.key else \
            ["-i", "srt://127.0.0.1:%d?mode=listener&transtype=live&passphrase=%s" % (self.port, self.word)]
        self.launch(FF + source + ["-c", "copy", "%s/%d.mkv" % (self.dir, self.runs + 1)])
        return self


def end_all():
    for p in RUNNING:
        if p.poll() is None:
            try:
                os.killpg(p.pid, signal.SIGKILL)
            except OSError:
                pass


class Take:
    """What one recording shows: the numbers of its pictures, and how sound and picture go together."""

    def __init__(self, path):
        self.path = path
        self.seen = [c for c in media.codes(path)]
        good = [c[1] for c in self.seen if c]
        if not good:
            raise RuntimeError("no numbered picture in " + path)
        self.unread = len(self.seen) - len(good)
        self.first, self.last, self.count = good[0], good[-1], len(good)
        steps = [(b - a) % media.LENGTH for a, b in zip(good, good[1:])]
        self.repeats = {}
        for a, s in zip(good, steps):
            if s == 0:
                self.repeats[a] = self.repeats.get(a, 0) + 1
        self.repeated, self.standing = sum(self.repeats.values()), 0
        # Pictures travel in another order than they are shown, up to three behind a later one. Where a stream is cut, one
        # or two that belong before the last are therefore gone with it. That is the end, not a gap.
        gaps = [(i, s - 1) for i, s in enumerate(steps) if 1 < s < media.LENGTH // 2]
        self.cut = sum(n for i, n in gaps if i >= len(steps) - 4 and n <= 3)
        self.gaps = [(i, n) for i, n in gaps if not (i >= len(steps) - 4 and n <= 3)]
        self.missing = sum(n for _, n in self.gaps)
        self.back = sum(1 for s in steps if s >= media.LENGTH // 2)
        sound = media.Sound(path, path + ".s16")
        self.sync = [o for _, _, o in media.offsets(self.seen, sound)]
        self.sound_s = sound.length / media.RATE
        sound.close()

    def beside(self, program):
        """Takes out what Program itself repeated, on a busy machine: the daemon's own recording repeats the same
        picture at least as often. What only this stream repeats remains."""
        for n, times in self.repeats.items():
            if times <= program.repeats.get(n, 0):
                self.standing += times
        self.repeated -= self.standing
        return self

    def whole(self):
        return self.missing == self.repeated == self.back == self.unread == 0

    def in_sync(self):
        """Within EBU R37: sound at most 40 ms early or 60 ms late."""
        return len(self.sync) > 0 and -40 <= min(self.sync) and max(self.sync) <= 60

    def says(self):
        sync = "sound %+.0f to %+.0f ms over %d flashes" % (min(self.sync), max(self.sync), len(self.sync)) if self.sync else "no flash heard"
        return "%d pictures, %d missing%s, %d repeated%s, %d out of order, %d unreadable, %d cut off at the end, %s" % (
            self.count, self.missing, " (after picture, how many: %s)" % self.gaps[:5] if self.gaps else "", self.repeated, " (and %d by Program itself)" % self.standing if self.standing else "", self.back, self.unread, self.cut, sync)


def lost_between(a, b):
    """Pictures that were shown after take `a` ended and before take `b` began."""
    return (b.first - a.last) % media.LENGTH - 1
