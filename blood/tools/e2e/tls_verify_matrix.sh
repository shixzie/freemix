#!/bin/sh
# Which FFmpegs really check a TLS server's certificate, against one real server (MediaMTX) with a good certificate,
# one for another name and a self-signed one. The rule tested here is the one in pkgs/live_sink/tls_checks.blood:
# where it trusts an FFmpeg, both bad certificates must be refused. Downloads are pinned by checksum. Linux x86-64.
# Uses the installed FFmpeg, one 7.1 Uses the installed FFmpeg, one 7.1 and one 8.1 from BtbN. HTTPS comes from Python's server: a file, and a
# playlist whose own server is good while its segments lie on the one under test. Set FM_TLS_INSTALLED_ONLY=1 to skip those two.
set -eu
W="${FM_WORK:?set FM_WORK to an empty scratch directory}"
S="$W/server"; T="$W/tools"; mkdir -p "$S" "$T/mtx"
SERVER=""; FEED=""; WEB=""
stop() { for p in $WEB $FEED $SERVER; do kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; done; SERVER=""; FEED=""; WEB=""; }
trap 'stop' EXIT
trap 'exit 130' INT TERM
fail() { echo "FAIL $1"; exit 1; }
get() { # url sha256 file
    curl -sSfL -m 300 -o "$3" "$1" || fail "download of $1"
    echo "$2  $3" | sha256sum -c - >/dev/null 2>&1 || fail "checksum of $1"
}
get https://github.com/bluenviron/mediamtx/releases/download/v1.23.0/mediamtx_v1.23.0_linux_amd64.tar.gz \
    cd82c51ba450f2a495a54e3a2780c63cfe06fc2686ef453171b71759f1c30bbc "$T/mtx.tgz"
tar -xzf "$T/mtx.tgz" -C "$T/mtx" mediamtx
set -- "installed=$(command -v ffmpeg)"
if [ -z "${FM_TLS_INSTALLED_ONLY:-}" ]; then
    B=https://github.com/BtbN/FFmpeg-Builds/releases/download/autobuild-2026-07-31-14-10
    get "$B/ffmpeg-n7.1.5-12-g1fdbca85aa-linux64-gpl-7.1.tar.xz" c1e6caf48923dd8e6bc5e54d51ba70c321175b8162ae9c414c392990e72f0e79 "$T/f71.txz"
    get "$B/ffmpeg-n8.1.2-34-g9b6c8969e0-linux64-gpl-8.1.tar.xz" 09fc77be269c7053e438b7e96548e4af97604faf96a42c4a3c56a1ad74c22c0a "$T/f81.txz"
    for v in f71 f81; do mkdir "$T/$v"; tar -xJf "$T/$v.txz" -C "$T/$v" --strip-components=1; set -- "$@" "$v=$T/$v/bin/ffmpeg"; done
fi

cd "$S"
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -keyout ca.key -out ca.pem -subj /CN=e2e-ca 2>/dev/null
leaf() {
    openssl req -newkey rsa:2048 -nodes -keyout "$1.key" -out "$1.csr" -subj "/CN=$2" 2>/dev/null
    printf 'subjectAltName=DNS:%s\nbasicConstraints=CA:FALSE\n' "$2" > "$1.ext"
    openssl x509 -req -in "$1.csr" -CA ca.pem -CAkey ca.key -CAcreateserial -days 2 -extfile "$1.ext" -out "$1.pem" 2>/dev/null
}
leaf good localhost
leaf wrong impostor.test
openssl req -x509 -newkey rsa:2048 -nodes -days 2 -keyout self.key -out self.pem -subj /CN=localhost -addext subjectAltName=DNS:localhost 2>/dev/null

mkdir web
ffmpeg -nostdin -v error -f lavfi -i testsrc=size=160x90:rate=25:duration=2 -c:v libx264 -preset ultrafast -pix_fmt yuv420p -f mpegts web/clip.ts
printf '#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\nhttps://localhost:18444/clip.ts\n#EXT-X-ENDLIST\n' > web/list.m3u8
cat > web.py <<'PY'
import functools, http.server, ssl, sys
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *a): pass
s = http.server.ThreadingHTTPServer(("127.0.0.1", int(sys.argv[1])), functools.partial(Quiet, directory="web"))
c = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER); c.load_cert_chain(sys.argv[2] + ".pem", sys.argv[2] + ".key")
s.socket = c.wrap_socket(s.socket, server_side=True); s.serve_forever()
PY
serve() {
    python3 -I web.py 18443 good 2>/dev/null & WEB=$!
    python3 -I web.py 18444 "$1" 2>/dev/null & WEB="$WEB $!"
    cat > server.yml <<YML
logLevel: info
hls: no
webrtc: no
srt: no
rtspEncryption: optional
rtspTransports: [tcp]
rtspAddress: 127.0.0.1:18554
rtspsAddress: 127.0.0.1:18322
rtspServerKey: $S/$1.key
rtspServerCert: $S/$1.pem
rtmpEncryption: optional
rtmpAddress: 127.0.0.1:11935
rtmpsAddress: 127.0.0.1:11936
rtmpServerKey: $S/$1.key
rtmpServerCert: $S/$1.pem
paths: { all_others: {} }
YML
    "$T/mtx/mediamtx" server.yml > server.log 2>&1 & SERVER=$!
    ffmpeg -nostdin -v error -re -f lavfi -i testsrc=size=160x90:rate=25 -c:v libx264 -preset ultrafast -g 25 -pix_fmt yuv420p \
        -f rtsp -rtsp_transport tcp rtsp://127.0.0.1:18554/key 2>/dev/null & FEED=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        sleep 1
        timeout 5 ffmpeg -nostdin -v error -rtsp_transport tcp -i rtsp://127.0.0.1:18554/key -frames:v 1 -f null - 2>/dev/null && return 0
    done
    fail "the local server did not start"
}
# The way a direct recording opens its source: address and options in a script on stdin.
pull() { # ffmpeg url
    printf "ffconcat version 1.0\nfile '%s'\noption tls_verify 1\noption ca_file %s\n" "$2" "$S/ca.pem" |
        timeout 15 "$1" -nostdin -v error -protocol_whitelist pipe,file,rtsps,rtsp,rtp,udp,tcp,tls,rtmps,rtmp,https,http,crypto -safe 0 \
        -f concat -i pipe:0 -frames:v 5 -f null - > pull.log 2>&1 && echo opened || echo refused
}
# The way a stream output publishes.
push() {
    timeout 15 "$1" -nostdin -v error -re -f lavfi -i testsrc=size=160x90:rate=25:duration=1 -c:v libx264 -pix_fmt yuv420p \
        -tls_verify 1 -ca_file "$S/ca.pem" -f flv "$2" > pull.log 2>&1 && echo opened || echo refused
}
trusts() { # ffmpeg way: the rule of tls_checks.blood
    major=$("$1" -hide_banner -version | sed -n 's/^libavformat *\([0-9]*\).*/\1/p')
    if "$1" -hide_banner -version | grep -q -e --enable-openssl && [ "$major" -lt 62 ]; then echo no; return; fi
    if [ "$2" = https-list ]; then echo no; return; fi
    if [ "$2" = rtsps-pull ]; then "$1" -hide_banner -h demuxer=rtsp | grep -q '^ *-tls_verify ' || { echo no; return; }; fi
    echo yes
}
: > results
for cert in good wrong self; do
    serve "$cert"
    for tool in "$@"; do
        name=${tool%%=*}; bin=${tool#*=}
        echo "$name rtsps-pull $cert $(pull "$bin" rtsps://localhost:18322/key)" >> results
        echo "$name rtmps-pull $cert $(pull "$bin" rtmps://localhost:11936/key)" >> results
        echo "$name https-file $cert $(pull "$bin" https://localhost:18444/clip.ts)" >> results
        echo "$name https-list $cert $(pull "$bin" https://localhost:18443/list.m3u8)" >> results
        echo "$name rtmps-push $cert $(push "$bin" "rtmps://localhost:11936/push-$name")" >> results
    done
    stop
done
bad=0
for tool in "$@"; do
    name=${tool%%=*}; bin=${tool#*=}
    for way in rtsps-pull rtmps-pull rtmps-push https-file https-list; do
        rule=$(trusts "$bin" "$way")
        set -- $(awk -v n="$name" -v w="$way" '$1==n && $2==w {print $4}' results)
        echo "$name $way: good=$1 wrong-name=$2 self-signed=$3 trusted=$rule"
        [ "$1" = opened ] || bad=1
        if [ "$rule" = yes ] && [ "$2$3" != refusedrefused ]; then bad=1; fi
        # Not needlessly strict either.
        if [ "$rule" = no ] && [ "$2$3" = refusedrefused ]; then bad=1; fi
    done
done
[ "$bad" = 0 ] || fail "tls verify: the rule does not match what FFmpeg did"
echo "PASS tls verify: FreeMix trusts exactly the FFmpegs and protocols that refused both impostors"
