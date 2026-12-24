"""`pkgs/sip`, as `freemix-sip-probe`, against baresip, linphonec, kamailio, sipsak and sipp."""
import sys
from sip_lib import *

STUDIO = 440
running = []


def keep(p):
    running.append(p)
    return p


def end(*programs):
    for p in programs:
        p.kill()
        running.remove(p)


def both_ways(name, heard, rate, gateway, hz):
    """The caller hears the studio and not itself; the studio hears the caller. Over the last second before the last half."""
    for who, samples, r, wanted, other in ((name, heard, rate, STUDIO, hz), ("the gateway", gateway, 48000, hz, STUDIO)):
        part = samples[-r * 3 // 2:-r // 2]
        # The file players of the phones slip now and then, which a whole second would count as a lower level.
        f = pitch(part, r, wanted)[0]
        a = steady(part, r, f)
        back = level(part, r, other)
        check("%s hears %d Hz (%.1f Hz, %.2f dB off) and not its own tone (%.0f dB)" % (who, wanted, f, db(a / 0.25), db(back / 0.25)),
              abs(f / wanted - 1) < 0.006 and abs(db(a / 0.25)) < 1 and db(back / 0.25) < -40, (len(samples), r))


def baresip_calls():
    port = free_port(20)
    gw = keep(Probe("gw-bare", port, "--answer", 300, "--seconds", 60, "--silence", 3000, "--tcp"))
    for law, name in (("PCMU", "Pcmu"), ("PCMA", "Pcma")):
        for way in ("udp", "tcp"):
            b = keep(Baresip("bare-%s-%s" % (law, way), "<sip:ana@127.0.0.1>;regint=0;audio_codecs=%s/8000/1" % law, 1000))
            b.do("dial", "sip:studio@127.0.0.1:%d;transport=%s" % (port, way))
            call = gw.event("incoming", 5, call=gw.count + 1)["call"]
            gw.count = call
            gw.event("talking", 5, call=call)
            time.sleep(5)
            if law == "PCMU":
                b.do("hangup")
                gw.event("ended", 5, call=call, why="SipWhy.TheyHungUp")
            else:
                gw.do("hangup")
                gw.event("ended", 5, call=call, why="SipWhy.HungUp")
                b.wait("goodbye", 5, lambda l: "session closed" in l or "terminated" in l.lower())
            both_ways("baresip (%s, %s)" % (law, way), *b.heard(), gw.heard(call), 1000)
            end(b)
    # It vanishes.
    b = keep(Baresip("bare-gone", "<sip:ana@127.0.0.1>;regint=0;audio_codecs=PCMU/8000/1", 1000))
    b.do("dial", "sip:studio@127.0.0.1:%d" % port)
    gw.count += 1
    gw.event("talking", 5, call=gw.count)
    time.sleep(1)
    end(b)
    began = time.monotonic()
    gw.event("ended", 8, call=gw.count, why="SipWhy.Lost")
    check("a killed baresip is gone after %.1f s of silence (limit 3)" % (time.monotonic() - began), time.monotonic() - began < 5)
    end(gw)


def baresip_controls():
    port = free_port(20)
    gw = keep(Probe("gw-hold", port, "--answer", 300, "--seconds", 60, "--silence", 3000))
    b = keep(Baresip("bare-hold", "<sip:ana@127.0.0.1>;regint=0;audio_codecs=PCMU/8000/1", 1000, mute=True))
    b.do("dial", "sip:studio@127.0.0.1:%d" % port)
    gw.event("talking", 5, call=1)
    b.do("sndcode", "4")
    gw.event("digit", 5, digit="4")
    gw.do("press 58")
    for digit in "58":
        b.wait("digit " + digit, 5, lambda l: re.search(r"(?i)(dtmf|telev|digit).*%s" % digit, l))
    check("digits go both ways with baresip", True)
    b.do("hold")
    gw.event("their_hold", 5, on=True)
    time.sleep(4)
    b.do("resume")
    gw.event("their_hold", 5, on=False)
    check("baresip holds for longer than the silence limit and comes back", not any(r.get("event") == "ended" for r in gw.rows()))
    time.sleep(1)
    gw.do("hold")
    time.sleep(4)
    gw.do("resume")
    time.sleep(3)
    b.do("hangup")
    gw.event("ended", 5, call=1, why="SipWhy.TheyHungUp")
    heard = gw.heard(1)
    quiet = max((sum(abs(v) for v in heard[i:i + 4800]) == 0) for i in range(48000 * 2, len(heard) - 4800, 4800))
    check("on hold the gateway hears nothing", quiet)
    f, a = pitch(heard[-72000:-24000], 48000, 1000)
    check("after two holds the gateway hears baresip again (%.1f Hz)" % f, a > 0.2 and abs(f - 1000) < 6, a)
    end(b)
    b = keep(Baresip("bare-dialled", "<sip:ana@127.0.0.1>;regint=0;audio_codecs=PCMU/8000/1", 1000))
    # The gateway dials.
    call = gw.do("dial sip:ana@127.0.0.1:%d" % b.port)
    gw.event("ringing", 5, call=call)
    b.do("accept")
    gw.event("talking", 5, call=call)
    time.sleep(5)
    gw.do("hangup")
    gw.event("ended", 5, call=call, why="SipWhy.HungUp")
    both_ways("baresip, dialled", *b.heard(), gw.heard(call), 1000)
    call = gw.do("dial sip:ana@127.0.0.1:%d" % b.port)
    gw.event("ringing", 5, call=call)
    b.do("hangup")
    print("info refused by baresip:", gw.event("ended", 5, call=call)["why"])
    call = gw.do("dial sip:ana@127.0.0.1:%d" % b.port)
    gw.event("ringing", 5, call=call)
    since = len(b.lines)
    gw.do("hangup")
    gw.event("ended", 5, call=call)
    b.wait("cancel", 5, lambda l: "session closed" in l, since)
    check("a call to baresip is refused there and cancelled here", True)
    end(gw, b)


def linphone_calls():
    port = free_port(20)
    gw = keep(Probe("gw-lin", port, "--answer", 300, "--seconds", 60, "--tcp"))
    count = 0
    for law in ("PCMU", "PCMA"):
        l = keep(Linphone("lin-" + law, 700, law))
        l.do("call sip:studio@127.0.0.1:%d%s" % (port, ";transport=tcp" if law == "PCMA" else ""))
        count += 1
        gw.event("talking", 8, call=count)
        time.sleep(1.5)
        l.do("7")
        gw.event("digit", 5, call=count, digit="7")
        l.do("pause")
        gw.event("their_hold", 5, call=count, on=True)
        time.sleep(1)
        l.do("resume")
        gw.event("their_hold", 5, call=count, on=False)
        time.sleep(5)
        if law == "PCMU":
            l.do("terminate")
            gw.event("ended", 5, call=count, why="SipWhy.TheyHungUp")
        else:
            gw.do("hangup")
            l.wait("end", 5, lambda x: "ended" in x)
        check("linphonec (%s): a digit, pause and resume" % law, True)
        both_ways("linphonec (%s)" % law, *l.heard(), gw.heard(count), 700)
        end(l)
    l = keep(Linphone("lin-dialled", 700, "PCMA"))
    call = gw.do("dial sip:lin@127.0.0.1:%d" % l.port)
    gw.event("ringing", 5, call=call)
    l.do("answer")
    gw.event("talking", 5, call=call)
    time.sleep(5)
    l.do("terminate")
    gw.event("ended", 5, call=call, why="SipWhy.TheyHungUp")
    both_ways("linphonec, dialled", *l.heard(), gw.heard(call), 700)
    end(l, gw)


def registrar():
    k = keep(Kamailio())
    common = ("--registrar", "127.0.0.1:%d" % k.port, "--domain", "pbx.test", "--login", "100", "--user", "100", "--expires", 8, "--answer", 300, "--seconds", 60)
    bad = keep(Probe("gw-bad", free_port(20), *common, env={"FM_SIP_PASSWORD": "blunder"}))
    bad.event("register_failed", 8, status=401)
    end(bad)
    gw = keep(Probe("gw-reg", free_port(20), *common, env={"FM_SIP_PASSWORD": "wonder"}))
    began = time.monotonic()
    gw.event("registered", 5)
    b = keep(Baresip("bare-reg", "<sip:200@pbx.test>;outbound=\"sip:127.0.0.1:%d\";auth_user=200;auth_pass=wonder;regint=60;audio_codecs=PCMA/8000/1" % k.port, 1000))
    b.wait("registration", 8, lambda l: "200 OK" in l)
    check("kamailio refuses a wrong password and takes a right one", True)
    call = gw.do("dial 200")
    gw.event("ringing", 5, call=call)
    b.do("accept")
    gw.event("talking", 5, call=call)
    time.sleep(5)
    b.do("hangup")
    gw.event("ended", 5, call=call, why="SipWhy.TheyHungUp")
    both_ways("baresip, dialled through kamailio", *b.heard(), gw.heard(call), 1000)
    b.do("dial", "sip:100@pbx.test")
    gw.event("incoming", 5, call=call + 1)
    gw.event("talking", 5, call=call + 1)
    time.sleep(5)
    gw.do("hangup")
    gw.event("ended", 5, call=call + 1, why="SipWhy.HungUp")
    both_ways("baresip, calling through kamailio", *b.heard(), gw.heard(call + 1), 1000)
    until("two renewals", 20, lambda: sum("REGISTERED 100" in l for l in list(k.lines)) >= 3)
    times = sum("REGISTERED 100" in l for l in list(k.lines))
    check("the registration of 8 s was renewed: %d accepted in %.0f s" % (times, time.monotonic() - began), True)
    shown = "\n".join(gw.lines)
    check("the password is in none of its output", "wonder" not in shown)
    end(gw, b, k)


def lossy():
    link = Link(0.05, 30)
    try:
        a, b = link.SIDES
        gw = keep(Probe("gw-loss", 5060, "--answer", 300, "--seconds", 40, "--allow", "10.77.0.0/24", "--report", 1000, at=a[1], inside=a[0]))
        phone = keep(Baresip("bare-loss", "<sip:ana@%s>;regint=0;audio_codecs=PCMU/8000/1" % b[1], 1000, port=5060, at=b[1], inside=b[0]))
        phone.do("dial", "sip:studio@%s:5060" % a[1])
        gw.event("talking", 20, call=1)
        time.sleep(20)
        row = [r for r in gw.rows() if r.get("call") == 1 and "played" in r][-1]
        phone.do("hangup")
        gw.event("ended", 25, call=1)
        heard = gw.heard(1)[48000 * 3:-48000]
        n = 960
        good = sum(level(heard[i:i + n], 48000, 1000) > 0.25 * 0.7 for i in range(0, len(heard) - n, n)) / (len(heard) // n)
        rate = 100 * row["concealed"] / max(1, row["played"])
        print("info lossy link: %d packets, %.1f%% lost; gateway: %d received, %d lost, jitter %d ms, late %d, %.1f%% of the sound made up, stalled %d ms, jumps %d" % (
            link.carried, 100 * link.lost / link.carried, row["received"], row["lost"], row["jitter_ms"], row["late"], rate, row["stalled"] / 8, row["jumps"]))
        check("5%% loss and 30 ms of jitter: the tone is within 3 dB in %.1f%% of 20 ms windows" % (100 * good), good > 0.93 and 2 < rate < 12)
        end(gw, phone)
    finally:
        link.close()


def rubbish():
    port = free_port(20)
    gw = keep(Probe("gw-rubbish", port, "--answer", 300, "--seconds", 20, "--tcp", "--report", 500))
    got = subprocess.run(["sipsak", "-s", "sip:studio@127.0.0.1:%d" % port, "-v"], capture_output=True, text=True, timeout=20)
    check("sipsak's OPTIONS is answered", got.returncode == 0 and "200" in got.stdout, (got.returncode, got.stdout[:400], got.stderr[:300]))
    r = random.Random(3)
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    for n in range(3000):
        text = bytes(r.randrange(256) for _ in range(r.randrange(1, 300))) if n % 3 else b"INVITE sip:a SIP/2.0\r\n" + bytes(r.randrange(10, 127) for _ in range(200)) + b"\r\n\r\n"
        s.sendto(text, ("127.0.0.1", port + n % 6))
        if n % 100 == 0:
            time.sleep(0.01)
    for n in range(40):
        t = socket.create_connection(("127.0.0.1", port), 2)
        t.sendall(b"INVITE sip:a SIP/2.0\r\nContent-Length: 99999999\r\n\r\n" if n % 2 else b"A" * 20000)
        if n % 4:
            t.close()
    got = subprocess.run(["sipsak", "-s", "sip:studio@127.0.0.1:%d" % port], capture_output=True, text=True, timeout=20)
    check("it still answers after 3000 bad packets and 40 bad connections", got.returncode == 0 and gw.p.poll() is None, (got.returncode, gw.lines[-3:]))
    end(gw)


def usage(pid):
    text = open("/proc/%d/status" % pid).read()
    return (int(re.search(r"VmRSS:\s+(\d+)", text).group(1)), int(re.search(r"Threads:\s+(\d+)", text).group(1)), len(os.listdir("/proc/%d/fd" % pid)))


def load(seconds):
    """20 calls at once from sipp, each talking for 15 s and followed by another."""
    port, home = free_port(60), folder("sipp")
    write_wav(home + "/say.wav", 8000, tone(600, 20, 8000), law=mulaw)
    open(home + "/call.xml", "w").write("""<?xml version="1.0" encoding="ISO-8859-1" ?>
<scenario name="talk">
<send retrans="500"><![CDATA[
INVITE sip:studio@[remote_ip]:[remote_port] SIP/2.0
Via: SIP/2.0/[transport] [local_ip]:[local_port];branch=[branch]
From: sipp <sip:sipp@[local_ip]:[local_port]>;tag=[pid]T[call_number]
To: <sip:studio@[remote_ip]:[remote_port]>
Call-ID: [call_id]
CSeq: 1 INVITE
Contact: <sip:sipp@[local_ip]:[local_port]>
Max-Forwards: 70
Content-Type: application/sdp
Content-Length: [len]

v=0
o=user1 53655765 2353687637 IN IP4 [local_ip]
s=-
c=IN IP4 [local_ip]
t=0 0
m=audio [rtpstream_audio_port] RTP/AVP 0
a=rtpmap:0 PCMU/8000
]]></send>
<recv response="100" optional="true"/>
<recv response="180" optional="true"/>
<recv response="200"/>
<send><![CDATA[
ACK sip:studio@[remote_ip]:[remote_port] SIP/2.0
Via: SIP/2.0/[transport] [local_ip]:[local_port];branch=[branch]
From: sipp <sip:sipp@[local_ip]:[local_port]>;tag=[pid]T[call_number]
To: <sip:studio@[remote_ip]:[remote_port]>[peer_tag_param]
Call-ID: [call_id]
CSeq: 1 ACK
Max-Forwards: 70
Content-Length: 0

]]></send>
<nop><action><exec rtp_stream="%s/say.wav,-1,0,PCMU/8000"/></action></nop>
<pause milliseconds="15000"/>
<send retrans="500"><![CDATA[
BYE sip:studio@[remote_ip]:[remote_port] SIP/2.0
Via: SIP/2.0/[transport] [local_ip]:[local_port];branch=[branch]
From: sipp <sip:sipp@[local_ip]:[local_port]>;tag=[pid]T[call_number]
To: <sip:studio@[remote_ip]:[remote_port]>[peer_tag_param]
Call-ID: [call_id]
CSeq: 2 BYE
Max-Forwards: 70
Content-Length: 0

]]></send>
<recv response="200"/>
</scenario>
""" % home)
    gw = keep(Probe("gw-load", port, "--calls", 24, "--answer", 100, "--seconds", seconds + 60, "--report", 1000, record=False))
    rounds = max(1, seconds // 15)
    before = usage(gw.p.pid)
    s = keep(Program("sipp", ["sipp", "-sf", home + "/call.xml", "-i", "127.0.0.1", "-p", str(free_port()), "-min_rtp_port", "30000", "-max_rtp_port", "39000",
                             "-m", str(20 * rounds), "-l", "20", "-r", "20", "-nostdin", "127.0.0.1:%d" % port]))
    marks, most, began = [], 0, time.monotonic()
    while s.p.poll() is None and time.monotonic() < began + seconds + 50:
        time.sleep(1)
        rows = gw.rows()
        most = max(most, max([r["live"] for r in rows if "live" in r] or [0]))
        if time.monotonic() > began + 5:
            marks.append(usage(gw.p.pid))
    ticks = sum(int(v) for v in open("/proc/%d/stat" % gw.p.pid).read().rsplit(")", 1)[1].split()[11:13]) / os.sysconf("SC_CLK_TCK")
    check("sipp finished %d calls, 20 at a time" % (20 * rounds), s.p.poll() == 0 and most == 20, (s.p.poll(), most, s.lines[-40:]))
    # What was reported last about each call.
    last = {}
    for r in gw.rows():
        if "received" in r:
            last[r["call"]] = r
    check("every call was heard: least %d packets, most lost %d, most made up %d ms, most stalled %d ms" % (min(r["received"] for r in last.values()), max(r["lost"] for r in last.values()),
          max(r["concealed"] for r in last.values()) // 8, max(r["stalled"] for r in last.values()) // 8), len(last) == 20 * rounds and min(r["received"] for r in last.values()) > 600)
    early, late = marks[len(marks) // 4], marks[-1]
    # What was recorded would be memory of the probe, so nothing is.
    check("memory %d -> %d KiB (at start %d), threads %d -> %d, files %d -> %d, %.1f%% of a core" % (early[0], late[0], before[0], early[1], late[1], early[2], late[2], 100 * ticks / (time.monotonic() - began)),
          late[0] < early[0] * 1.1 + 1024 and early[1:] == late[1:])
    until("nothing remembered", 40, lambda: [r for r in gw.rows() if "remembered" in r][-1]["remembered"] == 0)
    check("nothing is left of the calls", [r for r in gw.rows() if "live" in r][-1]["live"] == 0)
    end(s, gw)


def mulaw(v):
    sign, v = (0x80, -v) if v < 0 else (0, v)
    v = min(v, 32635) + 132
    e = v.bit_length() - 8
    return ~(sign | e << 4 | v >> e + 3 & 15) & 255


STORIES = {"baresip": baresip_calls, "controls": baresip_controls, "linphone": linphone_calls, "registrar": registrar, "lossy": lossy, "rubbish": rubbish}


def main():
    wanted = sys.argv[1:] or list(STORIES) + ["load:30"]
    try:
        for name in wanted:
            if name.startswith("load:"):
                load(int(name[5:]))
            else:
                STORIES[name]()
        print("PASS sip_interop")
        return 0
    except (Failed, OSError, subprocess.SubprocessError) as why:
        print("FAIL sip_interop: %s" % why)
        for p in running:
            print("--- %s (%s)" % (p.name, p.p.poll()))
            for line in p.lines[-14:]:
                print("    " + line[:260])
        return 1
    finally:
        for p in list(running):
            p.kill()


sys.exit(main())
