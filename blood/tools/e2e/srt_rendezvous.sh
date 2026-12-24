#!/bin/sh
# Why FreeMix refuses SRT rendezvous, and the change FFmpeg needs. libsrt.c binds the peer's address
# as if it were its own (7.1, 8.0 and master of 2026-12). This builds FFmpeg 7.1.1 twice, as released
# and with the change below, and connects each to srt-live-transmit in both directions.
# FreeMix does not depend on it. Linux x86-64, as root for apt.
set -eu
W="${FM_WORK:?set FM_WORK to an empty scratch directory}"
PIDS=""
stop() { for p in $PIDS; do kill -9 "$p" 2>/dev/null || true; done; PIDS=""; }
trap stop EXIT
trap 'exit 130' INT TERM
fail() { echo "FAIL $1"; exit 1; }
need=ffmpeg; command -v $need >/dev/null || fail "this script needs $need"
n=0
until { apt-get update -qq && apt-get install -y -qq srt-tools libsrt-openssl-dev gcc make pkg-config xz-utils; } >"$W/apt.log" 2>&1; do
    n=$((n + 1)); [ "$n" -lt 10 ] || fail "apt: $(tail -n 2 "$W/apt.log")"
    sleep 6
done
curl -sSfL -m 300 -o "$W/ffmpeg.txz" https://ffmpeg.org/releases/ffmpeg-7.1.1.tar.xz || fail "download of FFmpeg"
echo "733984395e0dbbe5c046abda2dc49a5544e7e0e1e2366bba849222ae9e3a03b1  $W/ffmpeg.txz" | sha256sum -c - >/dev/null 2>&1 || fail "checksum of FFmpeg"
mkdir "$W/src"; tar -xJf "$W/ffmpeg.txz" -C "$W/src" --strip-components=1

build() {
    make -j"$(nproc)" ffmpeg >"$W/make.log" 2>&1 || fail "build: $(grep -m3 error "$W/make.log")"
    cp ffmpeg "$W/$1"
}
cd "$W/src"
./configure --disable-everything --disable-x86asm --disable-doc --disable-autodetect --enable-libsrt --enable-protocol=libsrt,file,pipe \
    --enable-demuxer=mpegts --enable-muxer=mpegts --enable-decoder=mpeg2video --enable-parser=mpegvideo >"$W/configure.log" 2>&1 || fail "configure: $(tail -n 3 "$W/configure.log")"
build released
# The change. Reading "localaddr" and binding it is all that is needed.
python3 - libavformat/libsrt.c <<'PY' || fail "the source is not the expected one"
import sys
path = sys.argv[1]
s = open(path).read()
def one(a, b):
    global s
    assert s.count(a) == 1, a
    s = s.replace(a, b)
one("} SRTContext;", "    char *localaddr;\n} SRTContext;")
one('    { "mode",           "Connection mode', '    { "localaddr", "Local address for rendezvous (default: any)", OFFSET(localaddr), AV_OPT_TYPE_STRING, { .str = NULL }, .flags = D|E },\n    { "mode",           "Connection mode')
one("            if (srt_bind(fd, cur_ai->ai_addr, cur_ai->ai_addrlen)) {\n", """            /* The local side: the peer's port on `localaddr`, or on any address. */
            struct addrinfo local_hints = { .ai_family = cur_ai->ai_family, .ai_socktype = SOCK_DGRAM, .ai_flags = AI_PASSIVE | AI_NUMERICHOST }, *local = NULL;
            int refused = getaddrinfo(s->localaddr, portstr, &local_hints, &local) || srt_bind(fd, local->ai_addr, local->ai_addrlen);
            if (local)
                freeaddrinfo(local);
            if (refused) {
""")
one('        if (av_find_info_tag(buf, sizeof(buf), "listen_timeout", p)) {', '''        if (av_find_info_tag(buf, sizeof(buf), "localaddr", p)) {
            av_freep(&s->localaddr);
            s->localaddr = av_strndup(buf, strlen(buf));
        }
        if (av_find_info_tag(buf, sizeof(buf), "listen_timeout", p)) {''')
open(path, "w").write(s)
PY
build fixed
cd "$W"
ffmpeg -nostdin -v error -f lavfi -i testsrc=s=320x180:r=25:d=20 -c:v mpeg2video -b:v 1M -f mpegts in.ts
Q="mode=rendezvous&transtype=live&passphrase=rendezvous-pass"
# try BINARY DIRECTION PORT: the bytes that came through.
try() {
    rm -f "$W/got.ts"; : >"$W/got.ts"
    if [ "$2" = sends ]; then
        srt-live-transmit -q "srt://127.0.0.1:$3?$Q&adapter=127.0.0.2" file://con >"$W/got.ts" 2>/dev/null & PIDS="$PIDS $!"
        "$W/$1" -nostdin -v error -re -i "$W/in.ts" -c copy -f mpegts "srt://127.0.0.2:$3?$Q&localaddr=127.0.0.1" 2>"$W/$1.log" & PIDS="$PIDS $!"
    else
        ffmpeg -nostdin -v error -re -i "$W/in.ts" -c copy -f mpegts "udp://127.0.0.1:$(($3 + 100))?pkt_size=1316" 2>/dev/null & PIDS="$PIDS $!"
        srt-live-transmit -q "udp://127.0.0.1:$(($3 + 100))" "srt://127.0.0.1:$3?$Q&adapter=127.0.0.2" >/dev/null 2>&1 & PIDS="$PIDS $!"
        "$W/$1" -nostdin -v error -y -i "srt://127.0.0.2:$3?$Q&localaddr=127.0.0.1" -map 0:v -c copy -f mpegts "$W/got.ts" 2>"$W/$1.log" & PIDS="$PIDS $!"
    fi
    sleep 9
    stop
    sleep 0.3
    wc -c <"$W/got.ts"
}
port=24600
for r in 1 2 3; do
    for way in sends receives; do
        port=$((port + 1)); a=$(try released $way $port)
        port=$((port + 1)); b=$(try fixed $way $port)
        echo "  $way: FFmpeg as released $a bytes, with the change $b bytes; $(head -c 160 "$W/released.log" | tr '\n' ' ')"
        [ "$a" -eq 0 ] || fail "the released FFmpeg connected: FreeMix need not refuse rendezvous"
        [ "$b" -gt 100000 ] || fail "the changed FFmpeg did not connect: $(head -c 300 "$W/fixed.log")"
    done
    echo "PASS srt rendezvous, round $r: only the changed FFmpeg meets srt-live-transmit, in both directions"
done
