#!/bin/sh
# Which FFmpegs really check a TLS server's certificate, against one real server (MediaMTX) with a good certificate,
# one for another name, a self-signed one and one that ran out. The rule tested here is the one in pkgs/types/tls_checks.blood:
# where it trusts an FFmpeg, all bad certificates must be refused. Linux x86-64 or arm64.
# Uses the installed FFmpeg, one 7.1 and one 8.1 from BtbN; tools/ci/peers.sh fetches those two and mediamtx. Without one of
# them the others are judged, and the end is 77. HTTPS comes from Python's server: a file, and a
# playlist whose own server is good while its segments lie on the one under test. Set FM_TLS_INSTALLED_ONLY=1 to skip those two.
set -eu
W="${FM_WORK:?set FM_WORK to an empty scratch directory}"
S="$W/server"; T="$W/tools"; mkdir -p "$S" "$T"
SERVER=""; FEED=""; WEB=""
stop() { for p in $WEB $FEED $SERVER; do kill "$p" 2>/dev/null || true; wait "$p" 2>/dev/null || true; done; SERVER=""; FEED=""; WEB=""; }
trap 'stop' EXIT
trap 'exit 130' INT TERM
fail() { echo "FAIL $1"; exit 1; }
ffmpeg -hide_banner -protocols 2>/dev/null | grep -qw tls || { echo "NEEDS an FFmpeg with tls; $(command -v ffmpeg) has none"; exit 77; }
. tools/e2e/tls_lab.sh
( FM_WORK="$T"; . tools/e2e/url_server.sh )
set -- "installed=$(command -v ffmpeg)"
if [ -z "${FM_TLS_INSTALLED_ONLY:-}" ]; then
    for v in 7.1 8.1; do ! has_peer "ffmpeg-$v" ffmpeg.tar.xz || { tls_ffmpeg "$v" "$T/f$v"; set -- "$@" "f$v=$T/f$v/bin/ffmpeg"; }; done
fi

cd "$S"
tls_certificates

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
    "$T/mediamtx/mediamtx" server.yml > server.log 2>&1 & SERVER=$!
    # A publisher that comes before the server listens is refused and ends.
    for _ in $(seq 100); do ! grep -q 'RTSP\] started' server.log || break; sleep 0.1; done
    ffmpeg -nostdin -v error -re -f lavfi -i testsrc=size=160x90:rate=25 -c:v libx264 -preset ultrafast -g 25 -pix_fmt yuv420p \
        -f rtsp -rtsp_transport tcp rtsp://127.0.0.1:18554/key 2>/dev/null & FEED=$!
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        sleep 1
        timeout --foreground 5 ffmpeg -nostdin -v error -rtsp_transport tcp -i rtsp://127.0.0.1:18554/key -frames:v 1 -f null - 2>/dev/null && return 0
    done
    fail "the local server did not start: $(grep -m1 ERR server.log)"
}
# The way a direct recording opens its source: address and options in a script on stdin.
pull() { # ffmpeg url
    printf "ffconcat version 1.0\nfile '%s'\noption tls_verify 1\noption ca_file %s\n" "$2" "$S/ca.pem" |
        timeout --foreground 15 "$1" -nostdin -v error -protocol_whitelist pipe,file,rtsps,rtsp,rtp,udp,tcp,tls,rtmps,rtmp,https,http,crypto -safe 0 \
        -f concat -i pipe:0 -frames:v 5 -f null - > pull.log 2>&1 && echo opened || echo refused
}
# The way a stream output publishes.
push() {
    timeout --foreground 15 "$1" -nostdin -v error -re -f lavfi -i testsrc=size=160x90:rate=25:duration=1 -c:v libx264 -pix_fmt yuv420p \
        -tls_verify 1 -ca_file "$S/ca.pem" -f flv "$2" > pull.log 2>&1 && echo opened || echo refused
}
trusts() { # ffmpeg way host: the rule of pkgs/types/tls_checks.blood; what a login needs beyond it is not tested here
    says=$("$1" -hide_banner -version)
    number=$(echo "$says" | sed -n 's/^libavformat *\([0-9]*\)\. *\([0-9]*\).*/\1 \2/p')
    major=${number% *}; minor=${number#* }
    if echo "$says" | grep -q -e --enable-openssl && [ "$major" -lt 62 ]; then echo no; return; fi
    if [ "$3" = 127.0.0.1 ]; then
        if echo "$says" | grep -q -e --enable-openssl; then
            # 9.1 is 63.16. Development builds and 9.0 may compare too and are not believed: not judged. Nor is another library.
            if [ "$major" -lt 63 ]; then echo no; return; fi
            if [ "$major" -eq 63 ] && [ "$minor" -lt 16 ]; then echo unknown; return; fi
        elif ! echo "$says" | grep -q -e --enable-gnutls; then echo unknown; return; fi
    fi
    if [ "$2" = https-list ]; then echo no; return; fi
    if [ "$2" = rtsps-pull ]; then "$1" -hide_banner -h demuxer=rtsp | grep -q '^ *-tls_verify ' || { echo no; return; }; fi
    echo yes
}
judged=""; for tool in "$@"; do judged="$judged ${tool%%=*}"; done
: > results
for cert in good wrong self old; do
    serve "$cert"
    for tool in "$@"; do
        name=${tool%%=*}; bin=${tool#*=}
      for host in localhost 127.0.0.1; do
        echo "$name rtsps-pull $cert $(pull "$bin" rtsps://$host:18322/key) $host" >> results
        echo "$name rtmps-pull $cert $(pull "$bin" rtmps://$host:11936/key) $host" >> results
        echo "$name https-file $cert $(pull "$bin" https://$host:18444/clip.ts) $host" >> results
        echo "$name https-list $cert $(pull "$bin" https://$host:18443/list.m3u8) $host" >> results
        echo "$name rtmps-push $cert $(push "$bin" "rtmps://$host:11936/push-$name") $host" >> results
      done
    done
    stop
done
bad=0
for tool in "$@"; do
    name=${tool%%=*}; bin=${tool#*=}
    for way in rtsps-pull rtmps-pull rtmps-push https-file https-list; do for host in localhost 127.0.0.1; do
        rule=$(trusts "$bin" "$way" "$host")
        set -- $(awk -v n="$name" -v w="$way" -v h="$host" '$1==n && $2==w && $5==h {print $4}' results)
        echo "$name $way $host: good=$1 wrong-name=$2 self-signed=$3 expired=$4 trusted=$rule"
        [ "$1" = opened ] || bad=1
        if [ "$rule" = yes ] && [ "$2$3$4" != refusedrefusedrefused ]; then bad=1; fi
        # Not needlessly strict either.
        if [ "$rule" = no ] && [ "$2$3$4" = refusedrefusedrefused ]; then bad=1; fi
    done; done
done
[ "$bad" = 0 ] || fail "tls verify: the rule does not match what FFmpeg did"
echo "PASS tls verify: FreeMix trusts exactly the FFmpegs and protocols that refused all three impostors:$judged"
[ -n "${FM_TLS_INSTALLED_ONLY:-}" ] || { want_peer ffmpeg-7.1 ffmpeg.tar.xz; want_peer ffmpeg-8.1 ffmpeg.tar.xz; }
