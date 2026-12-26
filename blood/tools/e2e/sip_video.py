"""Video telephones in the real show: what they show is on Program, and they see the studio. See sip_video.sh."""
import sys
import sip_daemon as D
from sip_daemon import ANA, BO, Desk, held, keep, wanted
from sip_door import CODECS, Talker, door, tag
from sip_lib import Baresip, Link, until
import sip_lib as S
from rtc_lib import *

check = D.check
RED_BLUE, GREEN_YELLOW = ("R", "B"), ("G", "RG")
CAMERAS = {RED_BLUE: ("red", "blue"), GREEN_YELLOW: ("lime", "yellow")}


def film(name, colours, size="640x360", grain=0):
    """Two minutes, for baresip plays it only once. With `grain` it takes many packets."""
    path = "%s/%s.mp4" % (WORK, name)
    camera(path.replace(".mp4", "-once.mp4"), *CAMERAS[colours], size)
    ffmpeg("-stream_loop", "59", "-i", path.replace(".mp4", "-once.mp4"), *(["-vf", "noise=alls=%d:allf=t" % grain, "-c:v", "libx264", "-preset", "ultrafast"] if grain else ["-c", "copy"]), path)
    return path


class Video(Baresip):
    """baresip with a file for its camera, that can photograph what it sees."""
    def __init__(self, name, account, hz, codec, colours, grain=0, **more):
        self.film, self.codec = film(name, colours, grain=grain), codec
        super().__init__(name, account + ";video_codecs=%s" % codec, hz, mute=True, **more)

    def also(self):
        return """video_source avformat,%s
video_display fakevideo
video_size 640x360
video_bitrate 800000
video_fps 20
videnc_format yuv420p
avcodec_h264enc libx264
avcodec_h264dec h264
module %s.so
module avformat.so
module fakevideo.so
module snapshot.so
""" % (self.film, "avcodec" if self.codec == "h264" else "vp8")

    def sees(self):
        """The colours left and right of what is on its screen, and its size."""
        path = "%s/sees-%d.png" % (self.folder, time.monotonic_ns())
        self.do("snapshot_recv", path)
        end = time.monotonic() + 1
        while time.monotonic() < end and not (os.path.exists(path) and open(path, "rb").read()[-8:-4] == b"IEND"):
            time.sleep(0.02)
        if not os.path.exists(path):
            return None
        size = subprocess.run(["ffprobe", "-v", "error", "-show_entries", "stream=width,height", "-of", "csv=p=0", path], capture_output=True, text=True).stdout.strip()
        return look(path), size


def look(path, *more):
    raw = subprocess.run(["ffmpeg", "-v", "error", *more, "-i", path, "-vf", "scale=64:36", "-frames:v", "1", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"], capture_output=True).stdout
    if len(raw) < 64 * 36 * 3:
        return None
    # Two rows, for the white bar covers one of them at times.
    return tuple(reds(min((raw[(y * 64 + x) * 3:(y * 64 + x) * 3 + 3] for y in (9, 27)), key=sum)) for x in (16, 48))


def sees(phone, colours, what, seconds=4):
    got = []

    def there():
        got[:] = [phone.sees()]
        return got[0] and got[0][0] == colours
    began = time.monotonic()
    try:
        until(what, seconds, there)
    except (Failed, S.Failed):
        pass
    check("%s (%s, after %.1f s)" % (what, got[0] and got[0][1], time.monotonic() - began), got[0] and got[0][0] == colours, got)


def shown(take, colours, start, end, what, share=0.95):
    part, seen = take.colours(start, end + take.early)
    check("%s (%.0f %% of the pictures)" % (what, 100 * part), seen == colours and part >= share, (seen, take.story()))


def first(take, colours, after):
    """Seconds from a moment to the first picture with these colours."""
    begin = int((after + take.early) * take.rate)
    for frame in range(max(begin, 0), len(take.raw) // (take.w * take.h * 3)):
        if tuple(reds(min((take.pixel(frame, x, y) for y in (9, 27)), key=sum)) for x in (16, 48)) == colours:
            return (frame - begin) / take.rate
    return 99


def still(take, start, end):
    """The longest time in which the picture did not change: the bar of the cameras runs all the time."""
    size, longest, run, start = take.w * take.h * 3, 0, 0, start + take.early
    for frame in range(int(start * take.rate) + 1, int((end + take.early) * take.rate)):
        a, b = take.raw[(frame - 1) * size:frame * size], take.raw[frame * size:(frame + 1) * size]
        run = 0 if sum(abs(x - y) > 24 for x, y in zip(a[::7], b[::7])) > 8 else run + 1
        longest = max(longest, run)
    return (longest + 1) / take.rate


def talking(c):
    return c["live"] and c["state"] == "talking" and c["input"] == "done"


def comes(c, more=20):
    return talking(c) and c.get("picture") and c["picture"]["received"] > more and c["picture"]["sent"] > more


def account(name, codec="PCMU/8000/1", more=""):
    return '"%s" <sip:%s@127.0.0.1%s>;regint=0;audio_codecs=%s' % (name, name.lower(), more, codec)


def faces():
    """One in H.264 and one in VP8: each is seen in its own seat, and sees Program."""
    d = Desk("faces", "--sip-video")
    ana = keep(Video("faces-ana", account("Ana"), ANA, "h264", RED_BLUE))
    bo = keep(Video("faces-bo", account("Bo"), BO, "vp8", GREEN_YELLOW))
    ana.do("dial", "sip:9@" + d.sip)
    a = d.call("Ana")
    bo.do("dial", "sip:9@" + d.sip)
    b = d.call("Bo")
    d.take(5)
    d.begin()
    time.sleep(1)
    before = d.now()
    d.cli("sip", "answer", a["call"], 5)
    answered = d.now()
    d.cli("sip", "answer", b["call"], 6)
    row = d.call("Ana", comes)
    check("Ana talks in H.264, both ways", row["picture"]["codec"] == "h264" and row["picture"]["comes"] and row["picture"]["goes"], row)
    sees(ana, RED_BLUE, "Ana sees Program")
    row = d.call("Bo", comes)
    check("Bo in VP8", row["picture"]["codec"] == "vp8" and row["picture"]["comes"] and row["picture"]["goes"], row)
    sees(bo, RED_BLUE, "and so does Bo")
    one = d.span(3)
    d.take(6)
    sees(ana, GREEN_YELLOW, "a cut to Bo is on Ana's screen")
    sees(bo, GREEN_YELLOW, "and on Bo's")
    two = d.span(3)
    # Held, neither is seen, and both come back.
    d.cli("sip", "hold", b["call"])
    hold = d.span(4)
    d.cli("sip", "resume", b["call"])
    back = d.span(3)
    sees(bo, GREEN_YELLOW, "after a hold Bo still sees Program")
    print("info picture %s" % " | ".join(json.dumps(c["picture"]) for c in d.calls()["calls"]), flush=True)
    check("the operator reads it", " picture=h264 " in d.cli("sip") and " picture=vp8 " in d.cli("sip"))
    ana.do("hangup")
    d.gone(a["call"])
    d.finish()
    take = Take(d.record, d.early)
    late = first(take, RED_BLUE, answered)
    check("Ana is on Program %.1f s after the answer, and not before" % late, late < 2 and first(take, RED_BLUE, 0) > before - 0.1, take.story())
    shown(take, RED_BLUE, *one, "Ana is in her seat")
    shown(take, GREEN_YELLOW, *two, "Bo is in the other")
    check("both move (still for %.2f and %.2f s at most)" % (still(take, *one), still(take, *two)), still(take, *one) < 0.5 and still(take, *two) < 0.5)
    check("on hold Bo's picture leaves the seat", take.colours(hold[1] - 1.5, hold[1] + take.early)[1] == ("-", "-"), take.story())
    shown(take, GREEN_YELLOW, *back, "and it comes back")
    check("moving", still(take, *back) < 0.5)
    d.close()


def safe():
    """Pictures under keys, from SDP and from DTLS. What crosses the wire is sealed."""
    from sip_door import Tap
    port = S.free_port()
    d = Desk("safe", "--sip-video", "--sip-tls", str(port), "--sip-encrypted")
    at = int(d.sip.split(":")[1])
    tap = Tap(range(at + 2, at + 34))
    phones = []
    for name, hz, codec, colours, way, more in (("Ana", ANA, "h264", RED_BLUE, "dtls_srtp", {"dtls": "own"}), ("Bo", BO, "vp8", GREEN_YELLOW, "srtp-mand", {})):
        phone = keep(Video("safe-" + name.lower(), account(name, more=";transport=tls") + ";mediaenc=" + way, hz, codec, colours, ca=d.ca, **more))
        phone.do("dial", "sip:9@127.0.0.1:%d;transport=tls" % port)
        phones.append((phone, d.call(name), name, colours, way))
    d.begin()
    spans = []
    for n, (phone, c, name, colours, way) in enumerate(phones):
        d.cli("sip", "answer", c["call"], 5 + n)
        d.take(5 + n)
        got = d.call(name, comes)
        check("%s with %s is encrypted" % (name, way), got["encrypted"], got)
        sees(phone, colours, "%s sees Program" % name)
        spans.append(d.span(2))
    tap.close()
    d.finish()
    take = Take(d.record, d.early)
    for span, (_, _, name, colours, _) in zip(spans, phones):
        shown(take, colours, *span, "%s is on Program" % name)
    # Nobody without the keys can read a packet: every value comes as often as any other.
    body = b"".join(p[12:] for p in tap.udp if len(p) > 200 and 128 <= p[0] < 192 and p[1] & 127 not in (0, 8))
    kinds = {}
    for p in (p for p in tap.udp if len(p) > 1):
        kinds.setdefault((p[0], p[1] & 127), []).append(len(p))
    print("info on the wire: %s" % {k: (len(v), max(v)) for k, v in kinds.items()}, flush=True)
    most = max(body.count(bytes([v])) for v in range(256)) * 256 / max(len(body), 1)
    check("on the wire it is noise (%d kB, the commonest byte %.2f times its share)" % (len(body) // 1000, most), len(body) > 100000 and most < 1.2, most)
    d.close()


class Camera(Talker):
    """The telephone by hand, with a picture that FFmpeg makes; it can change its size in the middle of a call."""
    film = None

    def sdp(self, codec, way="sendrecv", video="vp8", limit=""):
        self.port_of_picture = S.free_port()
        kind = {"vp8": "a=rtpmap:98 VP8/90000\r\n", "h264": "a=rtpmap:98 H264/90000\r\na=fmtp:98 profile-level-id=42e00b;packetization-mode=1\r\n"}[video]
        return super().sdp(codec, way) + "m=video %d RTP/AVP 98\r\n%s%sa=rtcp-fb:98 nack pli\r\n" % (self.port_of_picture, limit, kind)

    def show(self, video, colours, size, to):
        path = film("cam-%s-%s" % ("".join(colours), size), colours, size)
        self.dark()
        make = {"vp8": ["-c:v", "libvpx", "-deadline", "realtime", "-b:v", "600k"], "h264": ["-c:v", "libx264", "-preset", "ultrafast", "-tune", "zerolatency", "-profile:v", "baseline"]}[video]
        self.film = subprocess.Popen(["ffmpeg", "-v", "error", "-re", "-stream_loop", "-1", "-i", path, "-an", *make, "-g", "20", "-payload_type", "98", "-f", "rtp",
                                      "rtp://127.0.0.1:%d?localrtpport=%d&localaddr=%s&pkt_size=1100" % (to, self.port_of_picture, self.at)], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        held.append(self.dark)

    def dark(self):
        if self.film:
            self.film.kill()
            self.film.wait()
            self.film = None


def places(ok):
    return int(re.search(r"m=audio (\d+)", ok)[1]), int((re.search(r"m=video (\d+)", ok) or (0, 0))[1])


def change():
    """A picture that changes its size and its shape in the middle of the call, a telephone that takes only small ones, and one without."""
    d = Desk("change", "--sip-video", inputs=(5, 6, 7))
    t = Camera(door(d))
    d.take(5)
    c = t.call(d, "tina", "PCMU", ANA, 5)
    _, there = places(t.ok)
    spans = []
    d.begin()
    for size in ("640x360", "320x180", "1280x720", "360x640"):
        had = d.call("tina")["picture"]["received"]
        t.show("vp8", RED_BLUE, size, there)
        # The camera itself takes a while to start.
        d.call("tina", lambda c: talking(c) and c["picture"]["received"] > had + 5)
        spans.append((size, d.span(2.5)))
    # A telephone of level 1.1 gets nothing larger than CIF.
    low = Camera(door(d), "127.0.0.7")
    low.call(d, "low", "PCMU", BO, 6)
    plain = Talker(door(d), "127.0.0.8")
    row = plain.call(d, "plain", "PCMU", 500, 7)
    check("a telephone without a picture talks as before", "picture" not in row and "m=video" not in plain.ok, row)
    d.finish()
    take = Take(d.record, d.early)
    for size, span in spans:
        if size == "360x640":
            continue
        shown(take, RED_BLUE, *span, "a picture of %s fills the seat" % size)
        check("and moves (still for %.2f s at most)" % still(take, *span), still(take, *span) < 0.6)
    frame = int((sum(spans[-1][1]) / 2 + take.early) * take.rate)
    edge, middle = [reds(take.pixel(frame, x, 9)) for x in (2, 61)], {reds(take.pixel(frame, x, y)) for x in (24, 27, 36, 39) for y in (9, 27)}
    check("an upright one stands between two bars", edge == ["-", "-"] and "R" in middle and "B" in middle, (edge, middle, [take.pixel(frame, x, 9) for x in range(0, 64, 4)], take.story()))
    t.dark()
    d.close()


def small():
    """What a telephone of H.264 level 1.1 gets: nothing that it could not decode."""
    d = Desk("small", "--sip-video")
    t = Camera(door(d))
    plain = t.sdp
    t.sdp = lambda codec, way="sendrecv": plain(codec, way, "h264", "b=AS:300\r\n")
    c = t.call(d, "small", "PCMU", ANA, 5)
    _, there = places(t.ok)
    d.take(5)
    t.show("h264", RED_BLUE, "320x180", there)
    d.call("small", comes)
    until("Ana's picture on Program", 5, lambda: d.call("small")["picture"]["received"] > 60)
    t.dark()
    # FFmpeg listens where it sent before; it asks for nothing, so a request by hand goes ahead of it.
    path = "%s/small.sdp" % WORK
    with open(path, "w") as f:
        f.write("v=0\r\no=- 1 1 IN IP4 127.0.0.1\r\ns=-\r\nc=IN IP4 127.0.0.1\r\nt=0 0\r\nm=video %d RTP/AVP 98\r\na=rtpmap:98 H264/90000\r\na=fmtp:98 packetization-mode=1\r\n" % t.port_of_picture)
    out = "%s/small.mkv" % WORK
    ear = subprocess.Popen(["ffmpeg", "-v", "error", "-y", "-protocol_whitelist", "file,udp,rtp", "-i", path, "-c", "copy", "-t", "4", out], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    held.append(ear.kill)
    ask = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    for _ in range(12):
        ask.sendto(struct.pack(">BBHII", 0x81, 206, 2, 7, 0), ("127.0.0.1", there + 1))
        time.sleep(0.6)
        if ear.poll() is not None:
            break
    ear.kill()
    ear.wait()
    said = subprocess.run(["ffprobe", "-v", "error", "-count_packets", "-show_entries", "stream=width,height,profile,level,nb_read_packets", "-of", "json", out], capture_output=True, text=True).stdout
    s = json.loads(said)["streams"][0]
    check("it gets %dx%d at level %.1f, %s" % (s["width"], s["height"], s["level"] / 10, s["profile"]), (s["width"] + 15) // 16 * ((s["height"] + 15) // 16) <= 396 and s["level"] <= 11 and "Baseline" in s["profile"], said)
    check("and it is Program", look(out) == RED_BLUE, look(out))
    d.close()


def loss():
    """2 % of all packets lost, both ways, and 20 ms of jitter."""
    link = Link(0.02, 20, outer=True)
    held.append(link.close)
    a, b = link.SIDES
    d = Desk("loss", "--sip-video", "--sip-allow", "10.77.0.0/24", at=a[1])
    d.take(5)
    d.begin()
    for n, (codec, colours) in enumerate((("h264", RED_BLUE), ("vp8", GREEN_YELLOW))):
        phone = keep(Video("loss-" + codec, '"Ana%d" <sip:ana@%s>;regint=0;audio_codecs=PCMU/8000/1' % (n, b[1]), ANA, codec, colours, grain=10, port=5060, at=b[1], inside=b[0]))
        phone.do("dial", "sip:9@" + d.sip)
        c = d.call("Ana%d" % n, seconds=20)
        d.cli("sip", "answer", c["call"], 5)
        answered = d.now()
        d.call("Ana%d" % n, comes, 20)
        span = d.span(10)
        view = []

        def there():
            view[:] = [phone.sees()]
            return view[0] and view[0][0] == colours
        try:
            until("Program on its screen", 4, there)
        except (Failed, S.Failed):
            pass
        row = d.call("Ana%d" % n)["picture"]
        print("info %s with loss: %s" % (codec, json.dumps(row)), flush=True)
        phone.do("hangup")
        d.gone(c["call"], 20)
        phone.kill()
        setattr(d, codec, (answered, span, colours, row, view))
        time.sleep(1)
    d.finish()
    print("info the link lost %d of %d" % (link.lost, link.carried), flush=True)
    take = Take(d.record, d.early)
    print("info Program: %s" % take.story(), flush=True)
    for codec in ("h264", "vp8"):
        answered, span, colours, row, view = getattr(d, codec)
        # The first whole picture may be lost too, and there is none before it that could stay.
        late = first(take, colours, answered)
        check("%s: it is there %.1f s after the answer" % (codec, late), late < 5, take.story())
        span = max(span[0], answered + late), span[1]
        check("%s: at least five seconds left to judge recovery" % codec, span[1] - span[0] >= 5, take.story())
        shown(take, colours, *span, "%s: its colours are right on Program" % codec)
        check("%s: Program is on its screen" % codec, view[0] and view[0][0] == colours, (view, take.story()))
        check("%s: it stands still for %.2f s at most, with %d packets lost" % (codec, still(take, *span), row["lost"]), still(take, *span) < 4 and row["received"] > 500 and row["lost"] > 0, row)
    frames, seconds = len(take.raw) // (take.w * take.h * 3), take.seconds
    check("and the show itself went on: %d pictures in %.1f s" % (frames, seconds), abs(take.seconds - len(take.sound) / 16000) < 0.2, (take.seconds, len(take.sound) / 16000))
    d.close()
    held.remove(link.close)
    link.close()


def out():
    """The studio calls a video telephone, and one that knows only sound."""
    d = Desk("out", "--sip-video", "--sip-allow", "127.0.0.0/8")
    d.take(5)
    ana = keep(Video("out-ana", account("Ana"), ANA, "h264", RED_BLUE))
    bo = keep(Baresip("out-bo", account("Bo"), BO, mute=True))
    for phone, name, place in ((ana, "ana", 5), (bo, "bo", 6)):
        d.cli("sip", "dial", "sip:%s@127.0.0.1:%d" % (name, phone.port), place)
        phone.wait("a call", 10, lambda l: "incoming call" in l.lower())
        phone.do("accept")
    row = d.call("ana", comes)
    check("who is called shows a picture in H.264, both ways", row["picture"]["codec"] == "h264" and row["picture"]["goes"], row)
    sees(ana, RED_BLUE, "and sees Program")
    row = d.call("bo", talking)
    check("the other one talks without", "picture" not in row, row)
    d.close()


STORIES = {"faces": faces, "out": out, "safe": safe, "change": change, "small": small, "loss": loss}

if __name__ == "__main__":
    code = 1
    try:
        for name in wanted or STORIES:
            print("-- " + name, flush=True)
            STORIES[name]()
        code = 0
    except (Failed, S.Failed, OSError, subprocess.SubprocessError, StopIteration, AttributeError, TypeError, KeyError, IndexError, ValueError) as why:
        import traceback
        print("FAIL sip_video: %s: %s\n%s" % (type(why).__name__, why, "".join(traceback.format_tb(why.__traceback__)[-3:])), flush=True)
    finally:
        for end in reversed(held):
            try:
                end()
            except Exception as error:
                print("  cleanup: %s" % error)
    if code == 0:
        print("PASS sip_video: %s" % " ".join(wanted or STORIES), flush=True)
    sys.exit(code)
