#!/usr/bin/python3 -I
"""Stands in for an FFmpeg with DeckLink cards, for adapter_daemon.sh. No card and no Blackmagic code is involved.

It answers `-devices`, `-sources`, `-sinks` and `-list_formats` in the words of libavdevice/decklink_*.cpp (FFmpeg 7.1). For
capture and playout it runs the real ffmpeg with the adapter's own command line, in which only the `decklink` device is replaced:
by a test picture for an input, and by a NUT file that keeps every UYVY value (as planes, without loss) for an output. The directory of this file holds
cards.json {name: {words, in, color}}, and NAME.lost while a cable is out.
"""
import json, os, signal, subprocess, sys, time

HERE = os.path.dirname(os.path.realpath(__file__))
CARDS = json.load(open(HERE + "/cards.json"))
REAL = "/usr/bin/ffmpeg"
FORMATS = [("ntsc", "720x486", "30000/1001", " (interlaced, lower field first)"), ("pal ", "720x576", "25000/1000", " (interlaced, upper field first)"),
           ("test", "320x180", "30000/1000", ""), ("Hp25", "1920x1080", "25000/1000", ""), ("Hi50", "1920x1080", "25000/1000", " (interlaced, upper field first)"),
           ("Hp30", "1920x1080", "30000/1000", ""), ("hp60", "1280x720", "60000/1000", "")]
args = sys.argv[1:]


def err(text):
    sys.stderr.write(text)
    sys.stderr.flush()


if "-devices" in args:
    print("Devices:\n D. = Demuxing supported\n .E = Muxing supported\n ---\n DE alsa            ALSA audio output\n DE decklink        Blackmagic DeckLink output")
    sys.exit(0)
for flag, title in (("-sources", "sources"), ("-sinks", "sinks")):
    if flag in args:
        print("Auto-detected %s for decklink:" % title)
        for name, card in CARDS.items():
            if flag == "-sinks" or card["in"]:
                print("  %s [%s] (none)" % (name, card["words"]))
        sys.exit(0)
if "-list_formats" in args:
    if args[-1] not in CARDS:
        err("[decklink @ 0x1] Could not open '%s'\nError opening input: Input/output error\n" % args[-1])
        sys.exit(1)
    err("[decklink @ 0x1] Supported formats for '%s':\n\tformat_code\tdescription" % args[-1])
    for code, size, rate, field in FORMATS:
        if code == "test" and os.path.exists(f"{HERE}/{args[-1]}.no-test-mode"):
            continue
        err("\n\t%s\t\t%s at %s fps%s" % (code, size, rate, field))
    err("\n")
    sys.exit(1)

at = args.index("decklink") - 1
capture = "-i" in args[at:] and args[-1] in ("pipe:1", "pipe:3")
lost = None
if capture:
    end = args.index("-i", at)
    name, options = args[end + 1], dict(zip(args[at + 2:end:2], args[at + 3:end:2]))
    if name not in CARDS:
        err("[decklink @ 0x1] Could not open input device from '%s'\n" % name)
        sys.exit(1)
    size, rate = next((s, r) for c, s, r, _ in FORMATS if c == options["-format_code"])
    lost = "%s/%s.lost" % (HERE, name)
    n = int(options.get("-channels", 2))
    tones = "|".join("0.25*sin(%d*2*PI*t)" % (500 * (k + 1)) for k in range(n))
    picture = "color=c=%s:s=%s:r=%s,format=gbrp,scale=out_color_matrix=%s:out_range=tv,format=uyvy422" % (
        CARDS[name]["color"], size, rate, "bt601" if int(size.split("x")[1]) <= 576 else "bt709")
    args[at:end + 2] = ["-re", "-f", "lavfi", "-i", "%s[out0];aevalsrc=%s:s=48000[out1]" % (picture, tones)]
else:
    while "decklink" in args:
        k = args.index("decklink")
        name = args[k + 3]
        if name not in CARDS:
            err("[decklink @ 0x1] Could not open '%s'\n" % name)
            sys.exit(1)
        args[k - 3:k + 4] = ["-c:v", "ffv1", "-pix_fmt", "yuv422p", "-f", "nut", "-flush_packets", "1", "-y", "%s/%s.nut" % (HERE, name)]
child = subprocess.Popen([REAL] + args, pass_fds=[3] if "pipe:3" in args else [])
for s in (signal.SIGTERM, signal.SIGINT):
    signal.signal(s, lambda *_: child.terminate())
out, frames = False, 0
while child.poll() is None:
    time.sleep(0.05)
    if lost and os.path.exists(lost) != out:
        out = not out
        frames += 1
        err("[decklink @ 0x1] Frame received (#%d) - %s - Frames dropped %d\n" % (frames, "No input signal detected" if out else "Input returned", frames))
sys.exit(child.returncode if child.returncode >= 0 else 255)
