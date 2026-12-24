"""See uvc_kernel.sh. Usage: uvc_kernel.py BIN WORK PORT KERNEL INITRD"""
import json, os, secrets, signal, socket, subprocess, sys, time, urllib.error, urllib.request

BIN, WORK, PORT, KERNEL, INITRD = sys.argv[1], sys.argv[2], int(sys.argv[3]), sys.argv[4], sys.argv[5]
W, H = 320, 180
BUNDLE, LOG, CONSOLE = WORK + "/show.freemix", WORK + "/daemon.log", WORK + "/console.log"
OPERATOR, VIEWER = secrets.token_hex(32), secrets.token_hex(32)
VIVID, USB = "platform:vivid-000", "usb-vhci_hcd.0-1"
children = []


def stop():
    for c in children:
        if c.poll() is None: c.kill()


def fail(text):
    print("FAIL " + text, file=sys.stderr)
    for name in (CONSOLE, LOG):
        if os.path.exists(name): print("--- %s\n%s" % (name, "".join(open(name, errors="replace").readlines()[-25:])), file=sys.stderr)
    stop(); os._exit(1)


def ok(text): print("PASS " + text, flush=True)


def need(what, text):
    if not what: fail(text)


def free():
    s = socket.socket(); s.bind(("127.0.0.1", 0)); n = s.getsockname()[1]; s.close(); return n


BRIDGE, SHELL, RECORD, MEASURE = free(), free(), free(), free()


def guest(command, seconds=60):
    """Runs a command in the emulated machine."""
    r = subprocess.run(["socat", "-t", str(seconds), "-", "TCP:127.0.0.1:%d" % SHELL], input=command.encode() + b"\nexit\n", capture_output=True, timeout=seconds + 30)
    return r.stdout.decode(errors="replace")


def http(method, path, body=None):
    r = urllib.request.Request("http://127.0.0.1:%d%s" % (PORT, path), method=method, data=json.dumps(body).encode() if body is not None else None,
                               headers={"Authorization": "Bearer " + OPERATOR, "Content-Type": "application/json"})
    try:
        with urllib.request.urlopen(r, timeout=10) as a: return a.status, a.read()
    except urllib.error.HTTPError as e: return e.code, e.read()
    except OSError as e: return 0, str(e).encode()


def port(number):
    code, body = http("GET", "/api/media/status")
    for d in json.loads(body)["device_ports"] if code == 200 else []:
        if d["device"]["id"] == number: return d["device"]
    return {"state": "absent", "retries": -1, "fault": None, "signal": None}


def wait(text, seconds, probe, step=0.2):
    end = time.monotonic() + seconds
    while True:
        got = probe()
        if got: return got
        if time.monotonic() > end: fail("%s: not within %d s; %s %s; Program %r" % (text, seconds, port(1), port(2), (look(), look(tuple((20 + 40 * k, 150) for k in range(8))))))
        time.sleep(step)


def look(places=((40, 90), (120, 90), (200, 90), (290, 90))):
    code, body = http("GET", "/api/monitor/program")
    if code != 200: return None
    raw = subprocess.run(["/usr/bin/ffmpeg", "-nostdin", "-v", "error", "-f", "png_pipe", "-i", "-", "-s", "%dx%d" % (W, H), "-sws_flags", "neighbor", "-f", "rawvideo", "-pix_fmt", "rgb24", "-"],
                         input=body, capture_output=True).stdout
    return [tuple(raw[(y * W + x) * 3:(y * W + x) * 3 + 3]) for x, y in places] if len(raw) == W * H * 3 else None


def near(got, wanted, t=6): return got is not None and all(abs(a - b) <= t for g, w in zip(got, wanted) for a, b in zip(g, w))


serial = 0
def cut(number):
    global serial
    end, got = time.monotonic() + 10, None
    while (now := json.loads(http("GET", "/api/status")[1]))["realized_program"] != number:
        # An input that is on Preview already is refused there.
        for what, body in ([] if now["realized_preview"] == number else [("preview", {"input": number})]) + [("cut", {})]:
            serial += 1
            got = http("POST", "/api/switch/" + what, dict(body, idempotency_key="cut-%d" % serial))
            if got[0] != 200: break
        if time.monotonic() > end: fail("cut to %d: %r" % (number, got))
        time.sleep(0.2)


# ---- pictures of the software camera, made by FFmpeg -----------------------------
def ffmpeg(*args): return subprocess.run(["/usr/bin/ffmpeg", "-nostdin", "-v", "error", *args], check=True, capture_output=True).stdout


BARS = [(200, 30, 40), (30, 160, 60), (30, 40, 200), (180, 180, 180)]
def bars(w, h): return "color=c=black:s=%dx%d," % (w, h) + ",".join("drawbox=x=%d:y=0:w=%d:h=%d:color=0x%02x%02x%02x:t=fill:replace=1" % ((k * w // 4, w // 4, h) + c) for k, c in enumerate(BARS))
def picture(w, h, form, rng): return "%s,format=gbrp" % bars(w, h).replace(",drawbox", ",format=gbrp,drawbox", 1) + ",scale=out_color_matrix=bt601:out_range=%s,format=%s" % (rng, form)


open(WORK + "/a.yuyv", "wb").write(ffmpeg("-f", "lavfi", "-i", picture(320, 180, "yuyv422", "tv"), "-frames:v", "1", "-f", "rawvideo", "-"))
jpeg = ffmpeg("-f", "lavfi", "-i", picture(160, 120, "yuvj422p", "pc"), "-frames:v", "1", "-c:v", "mjpeg", "-huffman", "default", "-q:v", "2", "-f", "mjpeg", "-")
# Cameras leave the usual Huffman tables out.
out, k, taken = jpeg[:2], 2, 0
while jpeg[k + 1] != 0xDA:
    n = 2 + int.from_bytes(jpeg[k + 2:k + 4], "big")
    if jpeg[k + 1] == 0xC4: taken += 1
    else: out += jpeg[k:k + n]
    k += n
need(taken > 0, "the test picture had no Huffman tables to leave out")
open(WORK + "/b.jpg", "wb").write(out + jpeg[k:])

# ---- the machine -------------------------------------------------------------------
began = time.monotonic()
children.append(subprocess.Popen(["qemu-system-x86_64", "-M", "q35", "-cpu", "max", "-accel", "tcg,thread=multi", "-smp", "4", "-m", "2048", "-nographic", "-no-reboot", "-nodefaults", "-serial", "stdio",
    "-kernel", KERNEL, "-initrd", INITRD, "-append", "console=ttyS0 quiet panic=-1",
    "-virtfs", "local,path=/,mount_tag=root,security_model=none,readonly=on,multidevs=remap",
    "-netdev", "user,id=n,restrict=on," + ",".join("hostfwd=tcp:127.0.0.1:%d-10.0.2.15:%d" % p for p in ((BRIDGE, 7001), (SHELL, 7002), (RECORD, 7003), (MEASURE, 7004))), "-device", "virtio-net-pci,netdev=n"],
    stdin=subprocess.DEVNULL, stdout=open(CONSOLE, "wb"), stderr=subprocess.STDOUT))
while "GUEST ready" not in open(CONSOLE, errors="replace").read():
    if children[0].poll() is not None or time.monotonic() - began > 240: fail("the emulated machine did not start")
    time.sleep(0.5)
print("   the emulated machine is up after %d s" % (time.monotonic() - began))
listed = ""
end = time.monotonic() + 90
while USB not in listed or VIVID not in listed:
    if time.monotonic() > end: fail("the adapter lists %r; %s" % (listed, guest("dmesg | tail -30; ls -l /dev/video*; cat /tmp/usb.log")))
    listed = guest("/tmp/adapter list 2>&1"); time.sleep(1)
print("   " + "\n   ".join(x[:150] for x in listed.splitlines() if "vivid-000" not in x or ",320x180@" in x or "," not in x))
need("%s/0,320x180@15:" % USB in listed and "%s/0,160x120@5:" % USB in listed and "Software Camera" in listed, "the USB camera's modes are not listed")
need("%s/0,320x180@15:" % VIVID in listed, "vivid's modes are not listed")
ok("the adapter lists the cameras of uvcvideo and vivid with their modes")

HDMI = "platform:vivid-001"
offers = [x.split("/0,")[1].rsplit(":", 1)[0] for x in listed.splitlines() if x.strip().startswith(HDMI + "/0,")]
print("   the HDMI input offers", offers)
timed = [x.split("/0,")[1].rsplit(":", 1)[0] for x in guest("/tmp/adapter --measure list 2>&1").splitlines() if x.strip().startswith(HDMI + "/0,")]
print("   the HDMI input, timed by its pictures:", timed)
need(len(timed) == 1 and timed[0] in offers, "the measured rate is not the one that the signal has: %r, offered %r; %s" % (timed, offers, guest("/tmp/adapter --measure list 2>&1 | tail -30")))
print("   the HDMI input's signal:", guest("v4l2-ctl -d $(for d in /sys/class/video4linux/*; do grep -q vivid-001 $d/name && echo /dev/$(basename $d); done) --get-dv-timings | grep -i 'width\\|height\\|frames'").split())
ok("vivid: an input that lists no rate is offered with the one it has, and timing its pictures finds the same")

# ---- the show ------------------------------------------------------------------------
subprocess.run([BIN + "/freemix-cli", "new", BUNDLE], check=True, stdout=subprocess.DEVNULL)
whole = json.load(open(BUNDLE + "/project.json")); p = whole["project"]
rate = {"num": 30, "den": 1}
p["settings"]["frame_rate"] = rate; p["settings"]["video"].update(dims={"width": W, "height": H}, rate=rate)
for k, row in enumerate(p["inputs"][:2]): row["kind"] = {"Device": {"stable_key": "camera %d" % (k + 1), "capture": {"width": W, "height": H, "frame_rate": rate}}}
p["main_mix"] = {"desired_program": p["inputs"][0]["id"], "desired_preview": p["inputs"][1]["id"]}
json.dump(whole, open(BUNDLE + "/project.json", "w"))
os.makedirs(WORK + "/adapters")
def adapter(name, to):
    path = "%s/adapters/%s" % (WORK, name)
    open(path, "w").write("#!/bin/sh\nexec /usr/bin/socat -t 0.2 STDIO TCP:127.0.0.1:%d\n" % to); os.chmod(path, 0o755)
adapter("cam", BRIDGE)


def serve(*inputs):
    args = [x for n in range(len(inputs)) for x in ("--allow-capture", str(n + 1), "--device-input", "%d=cam/%s" % (n + 1, inputs[n]))]
    d = subprocess.Popen([BIN + "/freemixd", "serve", BUNDLE, "--port", str(PORT), "--native-media", "--device-adapter", "cam=%s/adapters/cam" % WORK] + args,
                         stdout=open(LOG, "ab"), stderr=subprocess.STDOUT, env=dict(os.environ, FREEMIX_OPERATOR_TOKEN=OPERATOR, FREEMIX_VIEWER_TOKEN=VIEWER, HOME=WORK))
    children.append(d)
    end = time.monotonic() + 60
    while http("GET", "/api/status")[0] != 200:
        if d.poll() is not None: fail("the daemon ended with %d" % d.returncode)
        if time.monotonic() > end: fail("the daemon is not ready")
        time.sleep(0.2)
    return d


def halt(d):
    d.send_signal(signal.SIGTERM)
    try: need(d.wait(30) == 0, "the daemon ended with %d" % d.returncode)
    except subprocess.TimeoutExpired: fail("SIGTERM did not end the daemon")


BLACK = [(0, 0, 0)] * 4
daemon = serve("%s/0,320x180@15:bgra" % USB, "%s/0,320x180@15:nv12" % VIVID)
wait("the USB camera is on Program", 60, lambda: near(look(), BARS))
print("   USB camera, YUYV:", look())
print("   ", port(1))
ok("uvcvideo: the USB camera's raw pictures reach Program in the right colours")
cut(2)
# The eight bars of vivid's first pattern at 75 %, without the text that it writes over them.
VIVID_BARS = [(191, 191, 191), (191, 191, 0), (0, 191, 191), (0, 191, 0), (191, 0, 191), (191, 0, 0), (0, 0, 191), (0, 0, 0)]
PLACES = tuple((20 + 40 * k, 150) for k in range(8))
guest("v4l2-ctl -d $(for d in /sys/class/video4linux/*; do grep -q vivid $d/name && echo /dev/$(basename $d); done | head -1) -c osd_text_mode=2")
wait("vivid's bars are on Program", 60, lambda: near(look(PLACES), VIVID_BARS, 6))
print("   vivid:", look(PLACES), port(2))
ok("vivid: its colour bars reach Program")
cut(1)
wait("the USB camera is back", 20, lambda: near(look(), BARS))

# ---- faults ----------------------------------------------------------------------------
retries = port(1)["retries"]
guest("touch /tmp/usb/mute")
wait("a camera without pictures is no signal", 30, lambda: port(1)["signal"] is False)
wait("its input is black", 15, lambda: near(look(), BLACK, 2))
guest("rm /tmp/usb/mute")
wait("the picture returns", 30, lambda: near(look(), BARS))
need(port(1)["retries"] == retries, "a silent camera restarted the adapter")
ok("uvcvideo: a camera that stops sending is no signal, and returns without a restart")

guest("pkill -TERM -f uvc_usbip.py")
gone = wait("an unplugged camera is reported", 30, lambda: port(1)["state"] == "waiting" and port(1))
print("   ", gone)
wait("its input is black", 15, lambda: near(look(), BLACK, 2))
time.sleep(4)
need(port(1)["retries"] > gone["retries"], "no further attempts while the camera is out")
print("    while it is out:", port(1))
need(port(2)["state"] == "running", "the other camera did not run on")
guest("setsid /tmp/plug >/dev/null 2>&1 </dev/null &")
wait("a camera plugged in again returns", 60, lambda: near(look(), BARS))
ok("uvcvideo: an unplugged camera is black and is found again at the same socket")

dev = guest("for d in /sys/class/video4linux/*; do echo $(basename $d) $(cat $d/name); done")
node = "/dev/" + next(x.split()[0] for x in dev.splitlines() if "vivid" in x)
missing = lambda: port(2)["lost"]
lost, broken = missing(), port(2)["device_dropped"]
print("   ", guest("v4l2-ctl -d %s --list-ctrls-menus | grep -i 'inject\\|percent\\|disconnect'" % node).replace("\n", "\n    "))
guest("v4l2-ctl -d %s -c percentage_of_dropped_buffers=40" % node)
wait("frames that the driver loses are counted", 30, lambda: missing() > lost + 5)
need(port(2)["state"] == "running", "lost frames ended the capture")
guest("v4l2-ctl -d %s -c percentage_of_dropped_buffers=0 -c inject_v4l2_buf_flag_error=1" % node)
wait("a frame that the driver marks as broken is dropped", 15, lambda: port(2)["device_dropped"] > broken)
print("   ", port(2))
ok("vivid: lost and broken frames are counted and end nothing")
again = port(2)["retries"]
guest("v4l2-ctl -d %s -c disconnect=1" % node)
wait("a node that disappears is reported", 30, lambda: port(2)["retries"] > again)
print("   ", port(2))
ok("vivid: a node that disappears is a fault of its input alone")
halt(daemon)

# ---- compressed pictures ------------------------------------------------------------------
# This time the conversation with the driver is written down: apps/freemix-adapter-uvc/recorded_tests.blood holds one.
adapter("cam", RECORD)
whole = json.load(open(BUNDLE + "/project.json")); whole["project"]["inputs"][1]["kind"] = "Color"
json.dump(whole, open(BUNDLE + "/project.json", "w"))
daemon = serve("%s/0,160x120@5:bgra" % USB)
wait("the USB camera's JPEG pictures are on Program", 90, lambda: near(look(((60, 90), (120, 90), (190, 90), (260, 90))), BARS, 9))
print("   USB camera, MJPEG without tables:", look(((60, 90), (120, 90), (190, 90), (260, 90))), port(1))
ok("uvcvideo: MJPEG without Huffman tables reaches Program in the right colours")
halt(daemon)
record = guest("cat /tmp/record").splitlines()
need(len(record) > 40 and any(x.startswith("open 0 /dev/video") for x in record), "no recording: %r" % record[:5])
if os.environ.get("FM_RECORD"): print("\n".join("RECORD " + x for x in [x for x in record if not x.startswith("open 2 ")][:120]))

# ---- an input without a list of rates, and an isochronous camera -------------------------
width, rest = timed[0].split("x"); height, rate_text = rest.split("@")
adapter("cam", MEASURE)
daemon = serve("%s/0,%s:bgra" % (HDMI, timed[0]))
guest("v4l2-ctl -d $(for d in /sys/class/video4linux/*; do grep -q vivid-001 $d/name && echo /dev/$(basename $d); done) -c osd_text_mode=2")
wait("the HDMI input's bars are on Program", 90, lambda: near(look(PLACES), VIVID_BARS, 6))
print("   HDMI:", look(PLACES), port(1))
ok("vivid: the HDMI input reaches Program at its measured rate")
halt(daemon)

adapter("cam", BRIDGE)
guest("pkill -TERM -f uvc_usbip.py"); time.sleep(1)
guest("setsid /tmp/plug iso >/dev/null 2>&1 </dev/null &")
end = time.monotonic() + 60
while "%s/0,320x180@15:" % USB not in guest("/tmp/adapter list 2>&1"):
    if time.monotonic() > end: fail("no isochronous camera; %s" % guest("dmesg | tail -30; cat /tmp/usb.log"))
    time.sleep(1)
daemon = serve("%s/0,320x180@15:bgra" % USB)
wait("the isochronous camera is on Program", 60, lambda: near(look(), BARS))
kind = guest("cat /sys/bus/usb/devices/1-1:1.1/bAlternateSetting /sys/bus/usb/devices/1-1:1.1/ep_81/type").split()
need(kind == ["1", "Isoc"], "the camera does not stream isochronously: %r" % kind)
before = port(1)["presented"], port(1)["lost"], time.monotonic(); time.sleep(6)
now = port(1)["presented"], port(1)["lost"], time.monotonic()
print("   isochronous camera:", look(), "%.1f pictures/s, %d lost" % ((now[0] - before[0]) / (now[2] - before[2]), now[1] - before[1]), port(1))
ok("uvcvideo: an isochronous camera reaches Program in the right colours")
guest("pkill -TERM -f uvc_usbip.py")
wait("an unplugged isochronous camera is reported", 30, lambda: port(1)["fault"] == "unplugged")
guest("setsid /tmp/plug iso >/dev/null 2>&1 </dev/null &")
wait("it returns", 60, lambda: near(look(), BARS))
ok("uvcvideo: an isochronous camera is found again after unplugging")
halt(daemon)
stop()
print("PASS uvc_kernel", flush=True)
os._exit(0)
