"""Real SIP software as callers: baresip, linphonec, kamailio and sipp, and what they heard."""
import own_names  # noqa: F401
import fcntl, heapq, json, math, os, pty, random, re, select, signal, socket, struct, subprocess, threading, time

WORK = os.environ["FM_WORK"]
BIN = os.environ["FM_BIN"]


class Failed(Exception):
    pass


def check(name, good, detail=""):
    print(("ok   " if good else "FAIL ") + name + ("" if good else "  %r" % (detail,)), flush=True)
    if not good:
        raise Failed(name)


def free_port(count=1):
    """An even UDP port with `count` free ones from it, and free on TCP."""
    while True:
        # Below the range from which the system gives ports to outgoing connections, or one of those gets in between.
        port = random.SystemRandom().randrange(20000, 32000 - count, 2)
        held = []
        try:
            for n in range(count):
                u = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
                held.append(u)
                u.bind(("127.0.0.1", port + n))
            t = socket.socket()
            held.append(t)
            t.bind(("127.0.0.1", port))
            return port
        except OSError:
            continue
        finally:
            for h in held:
                h.close()


def until(what, seconds, probe):
    end = time.monotonic() + seconds
    while time.monotonic() < end:
        got = probe()
        if got:
            return got
        time.sleep(0.02)
    raise Failed("timed out: " + what)


def folder(name):
    path = os.path.join(WORK, name)
    os.makedirs(path, exist_ok=True)
    return path


# ------------------------------- sound -------------------------------

def read_raw(path):
    b = open(path, "rb").read()
    return [v / 32768.0 for (v,) in struct.iter_unpack("<h", b[:len(b) // 2 * 2])]


def read_wav(path):
    """Samples of the first channel and the rate; a file still being written counts too."""
    b = open(path, "rb").read()
    at, channels, rate = 12, 1, 48000
    while at + 8 <= len(b):
        kind, size = b[at:at + 4], struct.unpack("<I", b[at + 4:at + 8])[0]
        if kind == b"fmt ":
            channels, rate = struct.unpack("<HI", b[at + 10:at + 16])
        if kind == b"data":
            data = b[at + 8:]
            values = [v / 32768.0 for (v,) in struct.iter_unpack("<h", data[:len(data) // 2 * 2])]
            return values[::channels], rate
        at += 8 + size + size % 2
    return [], rate


def write_wav(path, rate, samples, law=None, channels=1):
    if law:
        data, kind, bits = bytes(law(int(s * 32767)) for s in samples), 7, 8
    else:
        data, kind, bits = b"".join(struct.pack("<h", int(s * 32767)) for s in samples), 1, 16
    size = bits // 8
    head = b"RIFF" + struct.pack("<I", 36 + len(data)) + b"WAVEfmt " + struct.pack("<IHHIIHH", 16, kind, channels, rate, rate * size * channels, size * channels, bits) + b"data" + struct.pack("<I", len(data))
    open(path, "wb").write(head + data)


def tone(hz, seconds, rate, level=0.25):
    return [level * math.sin(2 * math.pi * hz * n / rate) for n in range(int(seconds * rate))]


def level(samples, rate, hz):
    """Amplitude of one frequency."""
    if not samples:
        return 0.0
    w = 2 * math.pi * hz / rate
    c = s = 0.0
    for n, v in enumerate(samples):
        c += v * math.cos(w * n)
        s += v * math.sin(w * n)
    return 2 * math.hypot(c, s) / len(samples)


def pitch(samples, rate, hz):
    """The strongest frequency within 1% of `hz`, and its amplitude."""
    best = max(range(-20, 21), key=lambda k: level(samples, rate, hz * (1 + k / 2000)))
    return hz * (1 + best / 2000), level(samples, rate, hz * (1 + best / 2000))


def db(v):
    return 20 * math.log10(max(v, 1e-6))


def steady(samples, rate, hz, window=0.1):
    """The median level of the tone in windows, so that a gap or a slip does not count for all."""
    n = int(rate * window)
    values = sorted(level(samples[i:i + n], rate, hz) for i in range(0, len(samples) - n + 1, n))
    return values[len(values) // 2] if values else 0.0


# ------------------------------ software ------------------------------

class Program:
    """A child whose lines are kept."""
    def __init__(self, name, args, env=None, inside=None, tty=False):
        self.name, self.lines, self.cond = name, [], threading.Condition()
        if inside:
            args = ["ip", "netns", "exec", inside] + args
        full = dict(os.environ, **(env or {}))
        self.log = open(os.path.join(folder("logs"), name + ".log"), "a")
        if tty:
            self.fd, child = pty.openpty()
            self.p = subprocess.Popen(args, stdin=child, stdout=child, stderr=child, env=full, start_new_session=True)
            os.close(child)
        else:
            self.p = subprocess.Popen(args, stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, env=full, start_new_session=True)
            self.fd = self.p.stdout.fileno()
        self.reader = threading.Thread(target=self.read, daemon=True)
        self.reader.start()

    def read(self):
        rest = b""
        while True:
            try:
                got = os.read(self.fd, 65536)
            except OSError:
                got = b""
            if not got:
                return
            rest += got
            *whole, rest = re.split(rb"[\r\n]+", rest)
            with self.cond:
                for line in whole:
                    text = re.sub(r"\x1b\[[0-9;]*m", "", line.decode("utf-8", "replace"))
                    self.lines.append(text)
                    self.log.write("%.3f %s\n" % (time.time(), text))
                self.log.flush()
                self.cond.notify_all()

    def wait(self, what, seconds, fits, since=0):
        end = time.monotonic() + seconds
        with self.cond:
            while True:
                for line in self.lines[since:]:
                    if fits(line):
                        return line
                left = end - time.monotonic()
                if left <= 0:
                    raise Failed("%s: no %s; last %r" % (self.name, what, self.lines[-6:]))
                self.cond.wait(left)

    def type(self, text):
        os.write(self.fd, (text + "\n").encode())

    def kill(self, how=signal.SIGKILL):
        if self.p.poll() is None:
            try:
                os.killpg(self.p.pid, how)
            except ProcessLookupError:
                pass
        try:
            self.p.wait(8)
        except subprocess.TimeoutExpired:
            os.killpg(self.p.pid, signal.SIGKILL)
            self.p.wait(5)


class Probe(Program):
    """`freemix-sip-probe`."""
    def __init__(self, name, port, *more, at="127.0.0.1", env=None, inside=None, record=True):
        self.port, self.at, self.folder, self.count = port, at, folder(name), 0
        super().__init__(name, [BIN + "/freemix-sip-probe", "--listen", "%s:%d" % (at, port), "--record", self.folder if record else "", "--commands", self.folder + "/commands"] + [str(m) for m in more], env, inside)
        self.wait("start", 10, lambda l: "listening" in l)

    def do(self, what):
        """Tells it, and waits for what came of it."""
        with self.cond:
            since = len(self.lines)
        with open(self.folder + "/commands", "a") as f:
            f.write(what + "\n")
        got = json.loads(self.wait("answer to " + what, 5, lambda l: l.startswith('{"did"') or l.startswith('{"refused":"'), since))
        if "did" not in got:
            raise Failed("%s: %r" % (self.name, got))
        return got["call"]

    def rows(self):
        with self.cond:
            return [json.loads(l) for l in self.lines if l.startswith("{")]

    def event(self, name, seconds, **more):
        return json.loads(self.wait("event %s %r" % (name, more), seconds, lambda l: l.startswith("{") and
            (lambda r: r.get("event") == name and all(r.get(k) == v for k, v in more.items()))(json.loads(l))))

    def heard(self, call):
        return read_raw(os.path.join(self.folder, "call-%d.s16" % call))


def without_ipv6():
    """baresip opens an IPv6 socket for DNS, which it never uses here, and gives up where the kernel has none."""
    try:
        socket.socket(socket.AF_INET6, socket.SOCK_DGRAM).close()
        return {}
    except OSError:
        if os.path.exists(WORK + "/four.so"):
            return {"LD_PRELOAD": WORK + "/four.so"}
        with open(WORK + "/four.c", "w") as f:
            f.write("""#include <netinet/in.h>
#include <sys/syscall.h>
#include <unistd.h>
int socket(int a, int b, int c) { return syscall(SYS_socket, a == AF_INET6 ? AF_INET : a, b, c); }
int bind(int fd, const struct sockaddr *to, socklen_t n) {
    struct sockaddr_in any = {.sin_family = AF_INET};
    if (to->sa_family != AF_INET6) return syscall(SYS_bind, fd, to, n);
    any.sin_port = ((const struct sockaddr_in6 *)to)->sin6_port;
    return syscall(SYS_bind, fd, &any, sizeof any);
}
""")
        subprocess.run(["gcc", "-w", "-shared", "-fPIC", "-o", WORK + "/four.so", WORK + "/four.c"], check=True)
        return {"LD_PRELOAD": WORK + "/four.so"}


class Baresip(Program):
    """Speaks a file and records to one. With `mute` it has its built-in tone and records nothing: the recorder of
    baresip 1.1.0 (aufile) crashes now and then when a call is agreed anew, writing to a file it has closed."""
    def __init__(self, name, account, hz, port=0, at="127.0.0.1", inside=None, mute=False, opus=False, ca=None, own=None, dtls=None):
        """`dtls` is "own" when reports have a port of their own, and "mux" when they share that of the sound."""
        self.port, self.folder, self.control = port or free_port(12), folder(name), free_port()
        self.recording = os.path.join(self.folder, "heard.wav")
        write_wav(self.folder + "/say.wav", 8000, tone(hz, 120, 8000))
        open(self.folder + "/config", "w").write("""sip_listen %s:%d
rtp_ports %d-%d
net_af ipv4
net_interface %s
dns_server 127.0.0.1:53
audio_source aufile,%s/say.wav
audio_player aufile,%s
audio_alert aufile,%s/alert.wav
ausrc_srate 8000
auplay_srate 8000
ausrc_channels 1
auplay_channels 1
module_path /usr/lib/baresip/modules
module g711.so
module aufile.so
module_tmp uuid.so
module_tmp account.so
module_app menu.so
module_app ctrl_tcp.so
ctrl_tcp_listen 127.0.0.1:%d
""" % (at, self.port, self.port + 2, self.port + 10, at, self.folder, self.recording, self.folder, self.control))
        if opus:
            # Its codec takes 48 kHz stereo, and so do its files here.
            write_wav(self.folder + "/say.wav", 48000, [v for one in tone(hz, 60, 48000) for v in (one, one)], channels=2)
            text = open(self.folder + "/config").read()
            text = text.replace("srate 8000", "srate 48000").replace("_channels 1", "_channels 2").replace("module g711.so", "module opus.so")
            open(self.folder + "/config", "w").write(text)
        if mute:
            text = open(self.folder + "/config").read()
            text = re.sub("audio_source .*", "audio_source ausine,%d" % hz, re.sub("audio_(player|alert) .*\n", "", text)).replace("aufile.so", "ausine.so").replace("ausrc_srate 8000", "ausrc_srate 48000")
            open(self.folder + "/config", "w").write(text)
        open(self.folder + "/accounts", "w").write(account + "\n")
        open(self.folder + "/contacts", "w").write("")
        if ca:
            # Encrypted sound, and only studios whose certificate comes from `ca`.
            text = open(self.folder + "/config").read()
            open(self.folder + "/config", "w").write(text + "sip_cafile %s\nsip_verify_server yes\nmodule srtp.so\n" % ca)
        if own:
            # For whoever connects to it: a certificate and its key.
            with open(self.folder + "/own.pem", "w") as f:
                f.write("".join(open(part).read() for part in own))
            open(self.folder + "/config", "a").write("sip_certificate %s/own.pem\n" % self.folder)
        if dtls:
            open(self.folder + "/config", "a").write("module dtls_srtp.so\n%s" % ("rtcp_mux yes\n" if dtls == "mux" else ""))
        open(self.folder + "/config", "a").write(self.also())
        self.inside = inside
        super().__init__(name, ["baresip", "-f", self.folder, "-v"], without_ipv6(), inside)
        self.wait("start", 10, lambda l: "baresip is ready" in l)

    def also(self):
        """More lines for its configuration."""
        return ""

    def do(self, command, params=""):
        body = json.dumps({"command": command, "params": params, "token": "t"})
        script = "import socket,sys;s=socket.create_connection(('127.0.0.1',%d),5);s.sendall(sys.argv[1].encode());s.settimeout(3);print(s.recv(9999).decode('utf-8','replace'))" % self.control
        args = ["python3", "-c", script, "%d:%s," % (len(body), body)]
        if self.inside:
            args = ["ip", "netns", "exec", self.inside] + args
        return subprocess.run(args, capture_output=True, text=True, timeout=10).stdout

    def heard(self):
        return read_wav(self.recording)


def inside_probe(space, at, port):
    if subprocess.run(["ip", "netns", "exec", space, "python3", "-c", "import socket;socket.create_connection(('%s',%d),1)" % (at, port)], stderr=subprocess.DEVNULL).returncode:
        raise OSError("nothing there yet")


class Kamailio(Program):
    """The registrar and proxy of "pbx.test", which asks everybody for the password "wonder"."""
    def __init__(self, name="kamailio", at="127.0.0.1", inside=None, tls=None):
        """`tls` are the files of a certificate and its key; then there is a TLS port too."""
        self.port, home = free_port(), folder(name)
        self.tls = free_port() if tls else 0
        safe = """enable_tls=yes
listen=tls:%s:%d
loadmodule "tls.so"
modparam("tls", "certificate", "%s")
modparam("tls", "private_key", "%s")
modparam("tls", "tls_method", "TLSv1.2+")
modparam("tls", "verify_certificate", 0)
""" % (at, self.tls, *tls) if tls else ""
        open(home + "/k.cfg", "w").write("""#!KAMAILIO
debug=1
log_stderror=yes
children=2
auto_aliases=no
alias="pbx.test"
listen=udp:%s:%d
listen=tcp:%s:%d
%sloadmodule "tm.so"
loadmodule "tmx.so"
loadmodule "sl.so"
loadmodule "rr.so"
loadmodule "pv.so"
loadmodule "maxfwd.so"
loadmodule "textops.so"
loadmodule "siputils.so"
loadmodule "xlog.so"
loadmodule "usrloc.so"
loadmodule "registrar.so"
loadmodule "auth.so"
modparam("registrar", "min_expires", 4)
modparam("registrar", "max_expires", 8)
modparam("auth", "nonce_expire", 6)
request_route {
    if (!mf_process_maxfwd_header("10")) { sl_send_reply("483", "Too Many Hops"); exit; }
    if (is_method("CANCEL")) { if (t_check_trans()) t_relay(); exit; }
    if (has_totag()) {
        if (loose_route()) { t_relay(); exit; }
        if (is_method("ACK")) { if (t_check_trans()) t_relay(); exit; }
        sl_send_reply("404", "Not Here"); exit;
    }
    t_check_trans();
    if (is_method("REGISTER")) {
        if (!pv_www_authenticate("pbx.test", "wonder", "0")) { www_challenge("pbx.test", "1"); exit; }
        xlog("L_ERR", "REGISTERED $tU from $si:$sp expires $hdr(Expires)\\n");
        save("location"); exit;
    }
    if (!pv_proxy_authenticate("pbx.test", "wonder", "0")) { proxy_challenge("pbx.test", "1"); exit; }
    consume_credentials();
    record_route();
    if (!lookup("location")) { sl_send_reply("404", "Not Found"); exit; }
    t_relay();
}
""" % (at, self.port, at, self.port, safe))
        super().__init__(name, ["kamailio", "-DD", "-E", "-m", "32", "-M", "4", "-Y", home, "-w", home, "-f", home + "/k.cfg"], None, inside)
        end = time.monotonic() + 10
        while True:
            try:
                (inside_probe(inside, at, self.port) if inside else socket.create_connection((at, self.port), 1).close())
                return
            except OSError:
                if time.monotonic() > end or self.p.poll() is not None:
                    raise Failed("kamailio does not start: %r" % self.lines[-6:])
                time.sleep(0.1)


class Link:
    """An IP link between two network namespaces that loses and delays packets, both ways: the kernel here has no netem."""
    SIDES = (("fmsipa", "10.77.0.1"), ("fmsipb", "10.77.0.2"))

    def __init__(self, loss, jitter_ms, delay_ms=20, seed=7, outer=False, twice=0):
        """With `outer` the first side is this machine itself, not a namespace. The part `twice` of the packets comes twice."""
        self.twice, self.doubled = twice, 0
        self.loss, self.jitter, self.delay = loss, jitter_ms / 1000, delay_ms / 1000
        self.random, self.carried, self.lost, self.open = random.Random(seed), 0, 0, True
        self.remove()
        self.fds = []
        for n, (name, at) in enumerate(self.SIDES):
            fd = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
            fcntl.ioctl(fd, 0x400454CA, struct.pack("16sH", name.encode(), 0x1001))
            self.fds.append(fd)
            other = self.SIDES[1 - n][1]
            if outer and n == 0:
                for line in ("ip addr add %s peer %s dev %s" % (at, other, name), "ip link set %s up" % name):
                    subprocess.run(line.split(), check=True)
                continue
            for line in ("ip netns add " + name, "ip link set %s netns %s" % (name, name), "ip -n %s link set lo up" % name,
                         "ip -n %s addr add %s peer %s dev %s" % (name, at, self.SIDES[1 - n][1], name), "ip -n %s link set %s up" % (name, name)):
                subprocess.run(line.split(), check=True)
        threading.Thread(target=self.carry, daemon=True).start()

    def carry(self):
        waiting, count = [], 0
        while self.open:
            now = time.monotonic()
            while waiting and waiting[0][0] <= now:
                _, _, to, packet = heapq.heappop(waiting)
                try:
                    os.write(self.fds[to], packet)
                except OSError:
                    pass
            ready, _, _ = select.select(self.fds, [], [], max(0, min(0.05, waiting[0][0] - now)) if waiting else 0.05)
            for fd in ready:
                try:
                    packet = os.read(fd, 65536)
                except OSError:
                    continue
                self.carried += 1
                if self.random.random() < self.loss:
                    self.lost += 1
                    continue
                count += 1
                heapq.heappush(waiting, (time.monotonic() + self.delay + self.random.random() * self.jitter, count, 1 - self.fds.index(fd), packet))
                if self.twice and self.random.random() < self.twice:
                    count, self.doubled = count + 1, self.doubled + 1
                    heapq.heappush(waiting, (time.monotonic() + self.delay + self.random.random() * self.jitter, count, 1 - self.fds.index(fd), packet))

    def remove(self):
        for name, _ in self.SIDES:
            subprocess.run(["ip", "netns", "del", name], stderr=subprocess.DEVNULL)

    def close(self):
        self.open = False
        time.sleep(0.1)
        for fd in self.fds:
            os.close(fd)
        self.remove()


class Linphone(Program):
    """linphonec, whose microphone and speaker are files."""
    def __init__(self, name, hz, codec="PCMU", more="", at="127.0.0.1", inside=None, root=None, info=False):
        """With `info` it sends telephone keys as INFO requests."""
        self.folder, self.port, self.rate = folder(name), free_port(12), 48000
        for sub in ("/.local/share/linphone", "/.config/linphone"):
            os.makedirs(self.folder + sub, exist_ok=True)
        self.recording = self.folder + "/heard.wav"
        write_wav(self.folder + "/say.wav", 48000, tone(hz, 120, 48000))
        codecs = "".join("[audio_codec_%d]\nmime=%s\nrate=%d\nchannels=%d\nenabled=%d\n" % (n, c, r, k, c == codec) for n, (c, r, k) in enumerate((("PCMU", 8000, 1), ("PCMA", 8000, 1), ("opus", 48000, 2))))
        open(self.folder + "/rc", "w").write("""[sip]
sip_port=%d
sip_tcp_port=%d
sip_tls_port=0
use_ipv6=0
bind_address=%s
contact="Lin" <sip:lin@%s>
use_info=0
use_rfc2833=1
[rtp]
audio_rtp_port=%d
[net]
[sound]
echocancellation=0
agc=0
%s
%s""" % (self.port, self.port, at, at, self.port + 2, codecs, more))
        if root:
            # Encrypted sound, and only phone systems whose certificate comes from `root`.
            text = open(self.folder + "/rc").read()
            open(self.folder + "/rc", "w").write(text.replace("[sip]\n", "[sip]\nmedia_encryption=srtp\nmedia_encryption_mandatory=1\nroot_ca=%s\nverify_server_certs=1\nverify_server_cn=0\n" % root).replace("sip_tls_port=0", "sip_tls_port=-1"))
        if info:
            text = open(self.folder + "/rc").read()
            open(self.folder + "/rc", "w").write(text.replace("use_info=0\nuse_rfc2833=1", "use_info=1\nuse_rfc2833=0"))
        super().__init__(name, ["linphonec", "-d", "0", "-c", self.folder + "/rc"], {"HOME": self.folder, "TERM": "dumb"}, inside, tty=True)
        self.wait("start", 15, lambda l: "Warning: video" in l)
        time.sleep(0.5)
        for command in ("soundcard use files", "play " + self.folder + "/say.wav", "record " + self.recording):
            self.type(command)
            time.sleep(0.2)

    def do(self, command):
        self.type(command)

    def heard(self):
        return read_wav(self.recording)
