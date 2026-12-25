"""How long a guest still hears the studio after the producer takes the return sound away.

A steady 1 kHz tone is on Program. The browser plays into a sound server of its own, whose output is recorded: what counts is
what leaves the browser, not what its page believes."""
import os, subprocess, sys, threading, time
from array import array

os.environ["FM_RTC_CANVAS"] = "640x360"
from rtc_lib import *
from rtc_daemon import devices
from rtc_return import Show, mid

ROUNDS = int(os.environ.get("FM_RTC_ROUNDS", "8"))
BOUND = float(os.environ.get("FM_RTC_MUTE_MS", "150"))
RATE, PIECE = 48000, 240  # 5 ms


class Ear(threading.Thread):
    """The loudness of every 5 ms that the browser put out, with the time it was heard."""
    def __init__(self):
        super().__init__(daemon=True)
        place = WORK + "/ear.sock"
        subprocess.run(["pulseaudio", "-n", "--daemonize=yes", "--exit-idle-time=-1", "--log-target=file:%s/ear.log" % WORK, "--load=module-null-sink sink_name=ear rate=48000",
                        "--load=module-native-protocol-unix auth-anonymous=1 socket=" + place], env=dict(os.environ, HOME=WORK, XDG_RUNTIME_DIR=WORK), capture_output=True)
        wait("a sound server starts", 10, lambda: os.path.exists(place), 0.1)
        os.environ["PULSE_SERVER"] = "unix:" + place
        self.child = subprocess.Popen(["parec", "--device=ear.monitor", "--raw", "--format=s16le", "--channels=1", "--rate=%d" % RATE, "--latency-msec=5", "--process-time-msec=5"], stdout=subprocess.PIPE, bufsize=0)
        self.heard = []
        self.start()

    def run(self):
        while True:
            piece = b""
            while len(piece) < PIECE * 2:
                more = self.child.stdout.read(PIECE * 2 - len(piece))
                if not more:
                    return
                piece += more
            self.heard.append((time.time(), max(map(abs, array("h", piece))) / 32768))

    def loud(self, since):
        return [(at, v) for at, v in list(self.heard) if at >= since]


def main():
    held, code = [], 1
    try:
        ear = Ear()
        held.append(ear.child.kill)
        (eyes, mouth), _ = devices()
        studio = Show("mute", [11])
        held.append(studio.stop)
        studio.cli("guest", "open", role="ADMIN")
        browser = Chromium("mute", studio.ca, eyes, mouth)
        held.append(browser.close)
        guest = Guest(studio, browser, "Ana")
        guest.enter(11)
        wait("over WebRTC", 10, lambda: guest.look()["state"] == "connected", 0.2)
        wait("the tone is heard", 15, lambda: len([1 for _, v in ear.loud(time.time() - 1) if v > 0.02]) > 150, 0.2)
        guest.page.run("""(()=>{globalThis.__muted=[];const v=document.getElementById('return'),r=__peers.at(-1).getReceivers()[0];
v.addEventListener('volumechange',()=>{const s=r.getSynchronizationSources()[0];__muted.push([performance.timeOrigin+performance.now(),v.muted,s?s.rtpTimestamp:0]);});return true;})()""")
        level = mid([v for _, v in ear.loud(time.time() - 1)])
        tails, after, backs = [], [], []
        for n in range(ROUNDS):
            time.sleep(1.5)
            sent = time.time()
            studio.cli("guest", "return", guest.id, "program", "aux:A")
            done = time.time()
            time.sleep(1.5)
            last = max((at for at, v in ear.loud(sent) if v > level / 20), default=sent)
            expect = guest.page.run("globalThis.__cuts?__cuts.at(-1):0")
            tails.append(1000 * (last - done))
            if expect:
                after.append(1000 * (last - expect / 1000))
            if os.environ.get("FM_RTC_DEBUG"):
                print("  info told %.0f, sound ends %.0f, element %s" % (0, 1000 * last - (expect or 0), [("off" if m else "on", round(t - (expect or 0)), stamp) for t, m, stamp in guest.page.run("__muted")][-4:]), guest.page.run("globalThis.__said||null"), flush=True)
            sent = time.time()
            studio.cli("guest", "return", guest.id, "program", "master")
            backs.append(1000 * (wait("the tone is back", 5, lambda: next((at for at, v in ear.loud(sent) if v > level / 2), None), 0.05)[0] - time.time() + time.time() - sent))
        held_ms = guest.page.run("""(async()=>{const o={};for(const s of (await __peers.at(-1).getStats()).values())if(s.type==='inbound-rtp'){const n=s.jitterBufferEmittedCount||1;
o[s.kind]={held:1000*s.jitterBufferDelay/n,target:1000*s.jitterBufferTargetDelay/n,network:1000*s.jitterBufferMinimumDelay/n,concealed:s.concealedSamples,events:s.concealmentEvents,faster:s.removedSamplesForAcceleration,slower:s.insertedSamplesForDeceleration,played:s.estimatedPlayoutTimestamp};}return o;})()""")
        buffer = held_ms["audio"]["held"]
        print("  info buffers %s" % held_ms, flush=True)
        print("  info tone at %.2f; the last of it left the browser %s ms after the command had returned, median %.0f, most %.0f; the browser's jitter buffer holds %.0f ms" % (
            level, " ".join("%.0f" % t for t in tails), mid(tails), max(tails), buffer), flush=True)
        if after:
            print("  info after the page was told: %s ms, median %.0f, most %.0f" % (" ".join("%.0f" % t for t in after), mid(after), max(after)), flush=True)
        if BOUND:
            check("silent at the listener soon after the command", len(after) == ROUNDS and max(tails) <= BOUND, "at most %.0f ms, allowed %.0f" % (max(tails), BOUND))
        code = 0
    except Failed as why:
        print("FAIL mute: %s" % why, flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS mute", flush=True)
    return code


if __name__ == "__main__":
    sys.exit(main())
