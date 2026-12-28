"""Opens protected streams of a real server through the reader and looks for the login everywhere. See url_login.sh."""
import json, os, re, subprocess, sys, threading, time
from url_lib import *

probe, work = sys.argv[1], sys.argv[2]
USER, WORD, SRT = "PLANTEDuser", "PLANTED@s+w&rd", "PLANTEDpassphrase"
CONFIG = """
logLevel: debug
rtspAuthMethods: [METHOD]
rtspEncryption: optional
rtspAddress: 127.0.0.1:8554
rtspsAddress: 127.0.0.1:8322
rtpAddress: 127.0.0.1:8000
rtcpAddress: 127.0.0.1:8001
rtspServerKey: s.key
rtspServerCert: s.pem
rtmpEncryption: optional
rtmpAddress: 127.0.0.1:1935
rtmpsAddress: 127.0.0.1:1936
rtmpServerKey: s.key
rtmpServerCert: s.pem
hlsAddress: 127.0.0.1:8888
hlsVariant: mpegts
hlsAlwaysRemux: yes
hlsSegmentCount: 5
srtAddress: 127.0.0.1:8890
webrtc: no
moq: no
authInternalUsers:
  - user: any
    ips: ['127.0.0.1']
    permissions: [{action: publish}]
  - user: USER
    pass: 'WORD'
    permissions: [{action: read}]
paths:
  all_others:
    srtReadPassphrase: SRTPASS
"""


def openssl(*args):
    subprocess.run(["openssl", *args], check=True, stderr=subprocess.DEVNULL, cwd=work)


openssl("req", "-x509", "-newkey", "rsa:2048", "-nodes", "-keyout", "ca.key", "-out", "ca.pem", "-days", "2", "-subj", "/CN=fm-test")
openssl("req", "-newkey", "rsa:2048", "-nodes", "-keyout", "s.key", "-out", "s.csr", "-subj", "/CN=127.0.0.1")
open(f"{work}/ext", "w").write("subjectAltName=IP:127.0.0.1\n")
openssl("x509", "-req", "-in", "s.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "ext", "-out", "s.pem")
beep_flash(f"{work}/av.mp4", 200)
os.chdir(work)

login = {"user": USER, "password": WORD}
query = {"query": "user=PLANTEDuser&pass=PLANTED%40s%2Bw%26rd"}
ca = {"ca_file": f"{work}/ca.pem"}
loose = {"allow_unchecked_tls": True}
srt = {"stream_id": f"#!::m=request,r=live,u={USER},s={WORD}", "passphrase": SRT}
R, RS, M, MS = "rtsp://127.0.0.1:8554/live", "rtsps://127.0.0.1:8322/live", "rtmp://127.0.0.1:1935/live", "rtmps://127.0.0.1:1936/live"
H, S = "http://127.0.0.1:8888/live/index.m3u8", "srt://127.0.0.1:8890"
# (name, address, login, probe options, what must happen: a picture, or this reason)
RTSP = [("login", R, login, ["--tcp"], None), ("no login", R, {}, ["--tcp"], "Denied"), ("wrong login", R, {**login, "password": "PLANTEDwrong"}, ["--tcp"], "Denied"),
    ("rtsps login", RS, {**login, **loose}, ["--tcp"], None), ("rtsps login without consent", RS, login, ["--tcp"], "InvalidSpec")]
REST = [("rtmp token", M, query, [], None), ("rtmp no token", M, {}, [], "Denied"),
    # A server is not asked twice with a login that it refused, although it may be asked again for anything else.
    ("rtmp wrong token, with retries", M, {"query": "user=PLANTEDuser&pass=PLANTEDwrong"}, ["--retries", "5"], "Denied"),
    # This server hangs up without a word when there is no such stream. That is no refused login.
    ("rtmp stream that nobody sends yet", M.replace("live", "later"), query, [], "Unreachable"), ("rtmps token, our authority", MS, {**query, **ca}, [], None),
    ("rtmps token, unknown authority", MS, query, [], "Untrusted"), ("hls login", H, login, [], None), ("hls no login", H, {}, [], "Denied"),
    ("srt login and passphrase", S, srt, [], None), ("srt wrong passphrase", S, {**srt, "passphrase": "PLANTEDwrongone"}, [], "Unreachable"),
    ("srt passphrase, wrong login", S, {**srt, "stream_id": "#!::m=request,r=live,u=x,s=PLANTEDy"}, [], "Unreachable")]
good = total = 0


def table():
    """Every command line and environment on the machine, but this script's and the sender's own."""
    out = ""
    for name in os.listdir("/proc"):
        if name.isdigit() and int(name) != os.getpid():
            for part in ("cmdline", "environ"):
                try:
                    out += open(f"/proc/{name}/{part}", errors="replace").read().replace("\0", " ") + "\n"
                except OSError:
                    pass
    return out


def attempt(label, url, secret, options, want):
    global good, total
    total += 1
    with open("secret.json", "w") as f:
        json.dump(secret, f)
    child = subprocess.Popen([probe, url, "12", "--ticks", "45", "--retries", "0", "--secret", f"{work}/secret.json"] + options,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True)
    text, seen, ran = [], "", False
    reader = threading.Thread(target=lambda: text.extend(child.stdout), daemon=True)
    reader.start()
    while child.poll() is None:
        now = table()
        ran = ran or "pipe:0" in now
        if "PLANTED" in now:
            seen = now
        time.sleep(0.02)
    reader.join(5)
    text = "".join(text)
    played = "ticks=45 images=45" in text
    if want is None:
        right = played
    elif want == "any":
        right = not played and "ticks=0" in text and "Failed" in text
    else:
        right = not played and want in text and ("--retries" not in options or "Recovering" not in text)
    clean = not seen and "PLANTED" not in text and (ran or want == "InvalidSpec")
    ok = right and clean
    good += ok
    said = (re.findall(r"(?:Failed|refused) SourceError\.(\w+)", text) or ["-"])[-1]
    print(f"{'PASS' if ok else 'FAIL'} {label}: {'played' if played else 'reason ' + said}, login visible nowhere: {clean}"
        + (" tls_unchecked" if "tls_unchecked=true" in text else ""), flush=True)
    if not ok:
        print("    " + text[-500:])


log = open("send.log", "w")
for method, cases in (("basic", RTSP), ("digest", RTSP + REST)):
    mtx = server(work, CONFIG.replace("METHOD", method).replace("USER", USER).replace("WORD", WORD).replace("SRTPASS", SRT))
    sender = Sender(FF + ["-re", "-i", "av.mp4", "-c", "copy", "-f", "flv", "rtmp://127.0.0.1:1935/live"], log)
    time.sleep(8 if cases is not RTSP else 3)
    try:
        for label, *case in cases:
            attempt(f"rtsp {method}, {label}" if case[0].startswith("rtsp") else label, *case)
    finally:
        sender.stop()
        mtx.kill()
        mtx.wait()
    time.sleep(1)
print(f"url_login: {good}/{total} cases passed")
sys.exit(0 if good == total else 1)
