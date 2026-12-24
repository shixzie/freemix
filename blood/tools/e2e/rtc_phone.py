"""A caller by SIP as a guest: rings, is admitted, is heard, hears the show without itself, and goes. See rtc_phone.sh."""
from rtc_lib import *
from rtc_daemon import LOW, HIGH, devices


def without_ipv6():
    """baresip opens an IPv6 socket for DNS, which it never uses here, and gives up where the kernel has none."""
    try:
        socket.socket(socket.AF_INET6, socket.SOCK_DGRAM).close()
        return {}
    except OSError:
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


class Phone:
    """baresip, whose microphone and speaker are files."""
    def __init__(self, name, tone, codec="PCMA"):
        self.home, self.heard = "%s/%s.phone" % (WORK, name), "%s/%s.heard.wav" % (WORK, name)
        os.makedirs(self.home)
        ffmpeg("-f", "lavfi", "-i", "aevalsrc='if(lt(mod(t,1),0.6),0.4*sin(2*PI*%d*t),0)':s=8000:d=150" % tone, "-ac", "1", "-c:a", "pcm_s16le", self.home + "/say.wav")
        found = subprocess.run("dpkg -L baresip-core | grep aufile.so", shell=True, capture_output=True, text=True).stdout.strip()
        with open(self.home + "/config", "w") as f:
            f.write("module_path %s\nsip_listen 127.0.0.1:%d\nnet_interface 127.0.0.1\ndns_server 127.0.0.1:53\naudio_source aufile,%s/say.wav\naudio_player aufile,%s\naudio_alert aufile,%s/alert.wav\n"
                    "module g711.so\nmodule aufile.so\nmodule_tmp uuid.so\nmodule_tmp account.so\nmodule_app menu.so\n" % (os.path.dirname(found), free_port(socket.SOCK_DGRAM), self.home, self.heard, self.home))
        with open(self.home + "/accounts", "w") as f:
            f.write('"%s" <sip:%s@127.0.0.1>;regint=0;audio_codecs=%s\n' % (name, name.lower(), codec))
        open(self.home + "/contacts", "w").close()
        self.name, self.path = name, "%s/%s.call" % (WORK, name)

    def dial(self, uri):
        self.child = subprocess.Popen(["baresip", "-f", self.home, "-s", "-e", "/dial " + uri], stdin=subprocess.DEVNULL, stdout=open(self.path, "w"), stderr=subprocess.STDOUT, env=dict(os.environ, **without_ipv6()))

    def text(self):
        with open(self.path, errors="replace") as f:
            return f.read()

    def end(self):
        """As a person who hangs up: baresip says goodbye when told to stop."""
        if self.child.poll() is None:
            self.child.terminate()
            try:
                self.child.wait(8)
            except subprocess.TimeoutExpired:
                self.child.kill()
                self.child.wait()


def phone(held):
    (eyes, _), (_, mouth) = devices()
    port = 20000 + os.getpid() % 20000 // 2 * 2
    studio = Studio("phone", [5, 6], extra=["--guest-sip", "127.0.0.1:%d" % port])
    held.append(studio.stop)
    studio.cli("guest", "open", role="ADMIN")
    waiting = lambda name: next((p for p in studio.people() if p["name"] == name), None)

    stranger = Phone("Eve", 440)
    held.append(stranger.end)
    stranger.dial("sip:fmg1_%s@127.0.0.1:%d" % ("0" * 64, port))
    wait("a caller without an invitation is turned away", 10, lambda: "404" in stranger.text(), 0.1)
    check("and does not reach the lobby", not studio.people())

    code = studio.invite("Ana")
    ana = Phone("Ana", LOW)
    held.append(ana.end)
    ana.dial("sip:%s@127.0.0.1:%d" % (code, port))
    who, took = wait("the caller is in the waiting room", 10, lambda: waiting("Ana (phone)"), 0.1)
    wait("the phone rings", 5, lambda: "180 Ringing" in ana.text(), 0.1)
    time.sleep(1.5)
    check("nobody has answered yet", "Call established" not in ana.text() and not json.loads(studio.cli("talk", "--json"))["lines"])
    studio.cli("guest", "admit", who["guest"], "mic,chat")
    studio.cli("guest", "return", who["guest"], "none", "master")
    wait("admitting answers the call", 10, lambda: "Call established" in ana.text(), 0.1)
    slot = studio.person(who["guest"])["slot"]
    wait("the caller is a line", 10, lambda: any(line["guest"]["slot"] == slot for line in json.loads(studio.cli("talk", "--json"))["lines"]), 0.1)
    studio.cli("talk", "bind", slot, 5, "--guest", who["guest"])

    browser = Chromium("bo", studio.ca, eyes, mouth)
    held.append(browser.close)
    bo = Guest(studio, browser, "Bo")
    bo.enter(6)
    asked = time.monotonic()
    studio.cli("record", "start", "--wait")
    began = time.monotonic()
    now = lambda: time.monotonic() - began
    time.sleep(1)
    both = now()
    time.sleep(5)
    both = both, now()
    studio.cli("guest", "allow", who["guest"], "chat")
    time.sleep(1)
    muted = now()
    time.sleep(4)
    muted = muted, now()
    studio.cli("guest", "allow", who["guest"], "mic,chat")
    time.sleep(1)
    again = now()
    time.sleep(4)
    again = again, now()
    studio.cli("guest", "remove", who["guest"])
    wait("removing the guest ends the call", 10, lambda: "session closed" in ana.text().lower() or "terminated" in ana.text().lower(), 0.1)
    studio.cli("record", "stop", "--wait")
    ana.end()

    again_ana = Phone("Ana2", LOW, "PCMU")
    held.append(again_ana.end)
    again_ana.dial("sip:%s@127.0.0.1:%d" % (code, port))
    wait("the invitation does not work twice", 10, lambda: "404" in again_ana.text(), 0.1)
    cy = Phone("Cy", LOW, "PCMU")
    held.append(cy.end)
    cy.dial("sip:%s@127.0.0.1:%d" % (studio.invite("Cy"), port))
    who = wait("another caller, with the other codec", 10, lambda: waiting("Cy (phone)"), 0.1)[0]
    studio.cli("guest", "admit", who["guest"], "mic,chat")
    wait("is answered", 10, lambda: "Call established" in cy.text(), 0.1)
    time.sleep(1)
    cy.end()
    wait("hanging up leaves the lobby", 10, lambda: not waiting("Cy (phone)"), 0.1)
    held.remove(studio.stop)
    studio.stop()

    take = Take(studio.record, early=began - asked)
    floor = max(take.tone(*muted, LOW + off) for off in (-90, -60, 60, 90))
    quiet = [take.tone(muted[0] + k, muted[0] + k + 1, LOW) for k in range(int(muted[1] - muted[0]))]
    print("  info muted by second: %s, neighbours %.4f" % (" ".join("%.4f" % v for v in quiet), floor), flush=True)
    check("the caller is heard on Program", take.tone(*both, LOW) > 0.05, "%.4f" % take.tone(*both, LOW))
    # Bo speaks meanwhile, and the edges of their tone reach every frequency a little: compare with neighbours.
    loud = take.tone(*muted, LOW)
    check("the producer's mute", loud < max(0.004, 2 * floor) and loud < 0.02, "%.4f" % loud)
    check("and heard again", take.tone(*again, LOW) > 0.05, "%.4f" % take.tone(*again, LOW))
    # What the phone played, from its own file.
    raw = subprocess.run(["ffmpeg", "-v", "error", "-i", ana.heard, "-f", "f32le", "-ac", "1", "-ar", "16000", "-"], capture_output=True).stdout
    ear = Take.__new__(Take)
    ear.early, ear.sound = 0, struct.unpack("<%df" % (len(raw) // 4), raw)
    length = len(ear.sound) / 16000
    other, own = ear.tone(length - 12, length - 1, HIGH), ear.tone(length - 12, length - 1, LOW)
    check("the phone hears the other guest", other > 0.03, "%.4f in %.0f s" % (other, length))
    check("and never itself", own < other / 20, "%.4f" % own)
    return "baresip over UDP, PCMA and PCMU"


if __name__ == "__main__":
    held, code = [], 1
    try:
        line = phone(held)
        code = 0
    except Failed as why:
        print("FAIL phone: %s" % why, flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS phone: %d checks, %s" % (web_cdp.CHECKS[0], line), flush=True)
    sys.exit(code)
