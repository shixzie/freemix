"""Opens protected streams of a real server through the reader and looks for the login everywhere. See url_login.sh."""
import json, os, re, shutil, subprocess, sys, threading, time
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
rtmpServerCert: RTMPCERT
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
# The same key and authority, but for another host.
open(f"{work}/ext", "w").write("subjectAltName=DNS:impostor.test\n")
openssl("x509", "-req", "-in", "s.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-days", "2", "-extfile", "ext", "-out", "other.pem")
beep_flash(f"{work}/av.mp4", 200)
os.chdir(work)

login = {"user": USER, "password": WORD}
query = {"query": "user=PLANTEDuser&pass=PLANTED%40s%2Bw%26rd"}
ca = {"ca_file": f"{work}/ca.pem"}
loose = {"allow_unchecked_tls": True}
srt = {"stream_id": f"#!::m=request,r=live,u={USER},s={WORD}", "passphrase": SRT}
R, RS, M, MS = "rtsp://127.0.0.1:8554/live", "rtsps://127.0.0.1:8322/live", "rtmp://127.0.0.1:1935/live", "rtmps://127.0.0.1:1936/live"
H, S = "http://127.0.0.1:8888/live/index.m3u8", "srt://127.0.0.1:8890"
# What the installed FFmpeg checks: the certificate of an rtsps server from 8.0 on; whether it is that of the server when the
# address is a number, but not with OpenSSL before 9.1 (libavformat 63.16).
says = subprocess.run(["ffmpeg", "-version"], capture_output=True, text=True).stdout
number = [int(n) for n in re.search(r"^libavformat\s+(\d+)\.\s*(\d+)", says, re.M).groups()]
checks_rtsps = "-tls_verify" in subprocess.run(["ffmpeg", "-hide_banner", "-h", "demuxer=rtsp"], capture_output=True, text=True).stdout
blind_to_numbers = "--enable-openssl" in says and number < [63, 16]
# (name, address, login, probe options, what must happen: a picture, or this reason; what is known to be wrong with that, if
# anything; whether the computer knows our authority)
RTSP = [("login", R, login, ["--tcp"], None), ("no login", R, {}, ["--tcp"], "Denied"), ("wrong login", R, {**login, "password": "PLANTEDwrong"}, ["--tcp"], "Denied"),
    ("rtsps login, authority known to the computer", RS, {**login, **loose}, ["--tcp"], None, None, True),
    ("rtsps login, unknown authority", RS, {**login, **loose}, ["--tcp"], "Untrusted" if checks_rtsps else None,
        None if checks_rtsps else "this FFmpeg checks no rtsps certificate, so the login goes to any server; that is what allow_unchecked_tls permits"),
    ("rtsps login, authority in its file", RS, {**login, **ca, **loose}, ["--tcp"], "InvalidSpec",
        "a login file for rtsps takes no ca_file, so the authority of a camera must be in the computer's own list"),
    ("rtsps login without consent", RS, login, ["--tcp"], "InvalidSpec")]
# Here the rtmps server shows a certificate for another host.
OTHER = [("rtmps token, certificate of another host", MS, {**query, **ca}, [], None if blind_to_numbers else "Untrusted",
    "the token goes to a server that is not the one asked for: this FFmpeg does not compare an IP address with the certificate, and nothing refuses the login or says so"
    if blind_to_numbers else None)]
REST = [("rtmp token", M, query, [], None), ("rtmp no token", M, {}, [], "Denied"),
    # A server is not asked twice with a login that it refused, although it may be asked again for anything else.
    ("rtmp wrong token, with retries", M, {"query": "user=PLANTEDuser&pass=PLANTEDwrong"}, ["--retries", "5"], "Denied"),
    # This server hangs up without a word when there is no such stream. That is no refused login.
    ("rtmp stream that nobody sends yet", M.replace("live", "later"), query, [], "Unreachable"), ("rtmps token, our authority", MS, {**query, **ca}, [], None),
    ("rtmps token, unknown authority", MS, query, [], "Untrusted"), ("hls login", H, login, [], None), ("hls no login", H, {}, [], "Denied"),
    # This server has one answer for a wrong passphrase, a wrong login and a stream that nobody sends. It holds the one for
    # a login back for a random time, to slow guessing down, and SRT stops waiting after 3 s: then nothing was heard.
    ("srt login and passphrase", S, srt, [], None), ("srt wrong passphrase", S, {**srt, "passphrase": "PLANTEDwrongone"}, [], "NotFound"),
    ("srt passphrase, wrong login", S, {**srt, "stream_id": "#!::m=request,r=live,u=x,s=PLANTEDy"}, [], "NotFound|Unreachable")]
good = total = wrong = 0


# Many readers end within 30 ms, so looking at /proc now and then misses some. Each program that the reader starts by
# this name writes down its own arguments and environment first, as the kernel gave them, and then becomes the real one.
# TRUST stands for an authority in the computer's own list, which only root can change. FreeMix hands SSL_CERT_FILE to the
# FFmpeg of an output and not to that of an input, so it is set here, behind FreeMix. Of the TLS libraries only OpenSSL reads it.
RECORDER = """#!/bin/sh
cat /proc/$$/cmdline /proc/$$/environ </dev/null | tr '\\0\\n' '  ' >>'STARTS'/$$ || exit 97
echo >>'STARTS'/$$ || exit 97
[ ! -e 'TRUST' ] || export SSL_CERT_FILE='TRUST'
exec 'REAL' "$@"
"""
TRUST = f"{work}/trusted.pem"
starts, tools = f"{work}/starts", f"{work}/recorders"
os.mkdir(tools)
os.mkdir(starts)
for name in ("ffmpeg", "ffprobe"):
    with open(f"{tools}/{name}", "w") as f:
        f.write(RECORDER.replace("STARTS", starts).replace("TRUST", TRUST).replace("REAL", os.path.realpath(shutil.which(name))))
    os.chmod(f"{tools}/{name}", 0o755)
recorded = {**os.environ, "PATH": f"{tools}:{os.environ['PATH']}"}


def started():
    """What the programs started since the last call were given, one line for each, and forgets it."""
    lines = []
    for name in os.listdir(starts):
        with open(f"{starts}/{name}", errors="replace") as f:
            lines += f.read().splitlines()
        os.remove(f"{starts}/{name}")
    return lines


# The record has to show a login that is there, in either place, or it proves nothing.
for args, env in ((["-user", "PLANTEDargument"], {}), ([], {"FM_LOGIN": "PLANTEDvariable"})):
    subprocess.run(["ffmpeg", "-version", *args], env={**recorded, **env}, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    if not (len(shown := started()) == 1 and "PLANTED" in shown[0]):
        sys.exit("url_login: the record of started programs does not show a planted login")


def family(pid):
    """A second look: the command lines and environments of the reader and all below it, whatever their names."""
    out, todo = "", [pid]
    while todo:
        one = todo.pop()
        for part in ("cmdline", "environ", f"task/{one}/children"):
            try:
                with open(f"/proc/{one}/{part}", errors="replace") as f:
                    got = f.read()
            except OSError:
                continue
            if part.startswith("task"):
                todo += map(int, got.split())
            else:
                out += got.replace("\0", " ") + "\n"
    return out


def attempt(label, url, secret, options, want, known=None, trusted=False):
    global good, total, wrong
    total += 1
    with open("secret.json", "w") as f:
        json.dump(secret, f)
    if trusted:
        shutil.copy("ca.pem", TRUST)
    child = subprocess.Popen([probe, url, "12", "--ticks", "45", "--retries", "0", "--secret", f"{work}/secret.json"] + options,
        stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, env=recorded)
    text, seen = [], ""
    reader = threading.Thread(target=lambda: text.extend(child.stdout), daemon=True)
    reader.start()
    while child.poll() is None:
        now = family(child.pid)
        if "PLANTED" in now:
            seen = now
        time.sleep(0.1)
    reader.join(5)
    if trusted:
        os.remove(TRUST)
    text = "".join(text)
    played = "ticks=45 images=45" in text
    if want is None:
        # What is known to be wrong with an rtmps login is that nothing says so: with the notice it would be another fault.
        right = played and not (known and url.startswith("rtmps") and "tls_unchecked=true" in text)
    elif want == "any":
        right = not played and "ticks=0" in text and "Failed" in text
    else:
        # A stream that is lost while it plays has a reason too. Without consent nothing is opened, so nothing is counted.
        right = not played and any(word in text for word in want.split("|")) and ("ticks=0 " in text or want == "InvalidSpec")
    lines = started()
    readers = sum("pipe:0" in line for line in lines)
    # Without consent nothing may be started at all. A refused login is not tried again while this runs, whatever the retries.
    count = readers == 0 if want == "InvalidSpec" else readers == 1 if want == "Denied" else readers > 0
    clean = not seen and not any("PLANTED" in line for line in lines + [text])
    ok = right and clean and count
    good += ok
    said = (re.findall(r"(?:Failed|Recovering|refused)[^\n]*?SourceError\.(\w+)", text) or ["-"])[-1]
    print(f"{'PASS' if ok else 'FAIL'} {label}: {'played' if played else 'reason ' + said}, login visible nowhere: {clean}, readers started: {readers}"
        + (" tls_unchecked" if "tls_unchecked=true" in text else ""), flush=True)
    if known and ok:
        wrong += 1
        print("    KNOWN: " + known, flush=True)
    if not ok:
        print("    " + text[-500:])


log, left = open("send.log", "w"), 0
for method, cert, cases in (("basic", "other.pem", RTSP + OTHER), ("digest", "s.pem", RTSP + REST)):
    mtx = server(work, CONFIG.replace("METHOD", method).replace("USER", USER).replace("WORD", WORD).replace("SRTPASS", SRT).replace("RTMPCERT", cert))
    sender = Sender(FF + ["-re", "-i", "av.mp4", "-c", "copy", "-f", "flv", "rtmp://127.0.0.1:1935/live"], log)
    time.sleep(8 if REST[0] in cases else 3)
    try:
        for label, *case in cases:
            label = f"rtsp {method}, {label}" if case[0].startswith("rtsp") else label
            if case[5:] == [True] and checks_rtsps and "--enable-openssl" not in says:
                left += 1
                print(f"NOT SHOWN {label}: the TLS library of this FFmpeg does not read SSL_CERT_FILE", flush=True)
                continue
            attempt(label, *case)
    finally:
        sender.stop()
        mtx.kill()
        mtx.wait()
    time.sleep(1)
print(f"url_login: {good}/{total} cases passed" + (f", {wrong} of them KNOWN to be wrong" if wrong else "") + (f"; {left} not shown" if left else ""))
sys.exit(0 if good == total else 1)
