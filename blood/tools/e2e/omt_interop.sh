#!/bin/sh
# FreeMix's OMT hub against OMT's own code, libomtnet with libvmx, both built
# from GitHub at fixed commits by omt_lib.sh. Real sockets on loopback, both ways.
# Everything runs in a network namespace of its own, since libomtnet listens on
# every address: nothing outside this script can see it.
# Needs root, freemix-omt-probe in $FM_BIN, and the network to fetch and build.
. tools/e2e/omt_lib.sh
if [ "${1:-}" != inside ]; then
    [ -x "$FM_BIN/freemix-omt-probe" ] || omt_fail "freemix-omt-probe is not built"
    omt_tools
    omt_build
    "$FM_BIN/freemix-omt-probe" streams >"$FM_WORK/streams" || omt_fail "making streams"
    "$REF/decode" <"$FM_WORK/streams" || omt_fail "libvmx decodes FreeMix's streams to other pictures"
    echo "PASS libvmx and FreeMix decode FreeMix's streams to the same bytes"
    exec unshare -n -m "$0" inside
fi
fail() { omt_fail "$1"; }
omt_inside
reference() { "$DOTNET_ROOT/dotnet" "$REF/bin/omt_reference.dll" "$@"; }
probe() { "$FM_BIN/freemix-omt-probe" "$@"; }
until_line() { i=0; until grep -q "$2" "$1" 2>/dev/null; do i=$((i + 1)); [ $i -lt 200 ] || { cat "$1"; return 1; }; sleep 0.1; done; }
bad=0
# want NAME FILE PATTERN...: every pattern must be in the last line of the report
want() {
    check="$1"; line="$(grep -E '^(sent|received|reference failed)' "$2" | tail -1)"; shift 2
    echo "  $line"
    for p in "$@"; do echo "$line" | grep -Eq "$p" || { echo "FAIL $check: expected $p"; bad=$((bad + 1)); return 0; }; done
    echo "PASS $check"
}
# 1000 Hz at 0.25, 500 Hz at 0.5, silence and 250 Hz at 0.125, within 2 %.
TONE='tones=(99[0-9]|100[0-9]):(2[45][0-9]),(49[5-9]|50[0-5]):(49[0-9]|50[0-9]|51[0]),0:0,(24[7-9]|25[0-3]):(12[3-7])( |$)'
MANY='(pictures)=([5-9][0-9]|[1-9][0-9][0-9]) '
BLOCKS='blocks=([5-9][0-9]|[1-9][0-9][0-9]) rate=48000'
CLOSE='worst=[0-3](\.[0-9]+)? ordered=[Tt]rue'

port=6410
# out NAME MODE WIDTH HEIGHT KIND PATTERN ARGS...: FreeMix sends, the reference receives
out() {
    port=$((port + 1)); name="$1"; mode="$2"; w="$3"; h="$4"; kind="$5"; pattern="$6"; shift 6
    probe send --port $port --mode "$mode" --width "$w" --height "$h" --seconds 8 "$@" >"$FM_WORK/$name.ours" 2>&1 & a=$!; PIDS="$PIDS $a"
    until_line "$FM_WORK/$name.ours" '^ready' || { bad=$((bad + 1)); return 0; }
    reference receive "omt://127.0.0.1:$port" 5 "$kind" >"$FM_WORK/$name.theirs" 2>&1 || true
    wait $a || true
    want "$name (reference receives)" "$FM_WORK/$name.theirs" "$MANY" "$pattern" "$CLOSE" "$BLOCKS" "$TONE" 'sender=FreeMix'
    want "$name (FreeMix sends)" "$FM_WORK/$name.ours" 'frames=[1-9][0-9]+ ' 'missed=0 receivers=[12] preview=true program=true'
}
# back NAME KIND WIDTH HEIGHT PATTERN ARGS...: the reference sends, FreeMix receives
back() {
    name="$1"; kind="$2"; w="$3"; h="$4"; pattern="$5"; close="$6"; shift 6
    reference send "$name" 9 "$w" "$h" "$kind" >"$FM_WORK/$name.theirs" 2>&1 & a=$!; PIDS="$PIDS $a"
    until_line "$FM_WORK/$name.theirs" '^ready' || { bad=$((bad + 1)); return 0; }
    probe receive --port "$(sed -n 's/^ready port=//p' "$FM_WORK/$name.theirs")" --seconds 5 "$@" >"$FM_WORK/$name.ours" 2>&1 || true
    wait $a || true
    want "$name (FreeMix receives)" "$FM_WORK/$name.ours" "$MANY" "$pattern" "$close" "$BLOCKS" "$TONE" 'corrupt=0 unsupported=0'
    want "$name (reference sends)" "$FM_WORK/$name.theirs" 'video=[1-9][0-9]+ audio=[1-9]' 'connections=[12] ' 'program=True'
}

out vmx-720 vmx 1280 720 bgra '1280x720@30/1 codec=BGRA'
out vmx-1080 vmx 1920 1080 bgra '1920x1080@30/1 codec=BGRA'
out vmx-1080i vmx 1920 1080 bgra '1920x1080@30000/1001 codec=BGRA flags=Interlaced' --interlaced --rate 30000 --rate-den 1001
out vmx10-1080i vmx10 1920 1080 deep '1920x1080@30/1 codec=P216 flags=Interlaced,HighBitDepth' --interlaced
out vmx-alpha vmx-alpha 1280 720 bgra '1280x720@30/1 codec=BGRA flags=Alpha'
out vmx10 vmx10 1280 720 deep '1280x720@30/1 codec=P216 flags=HighBitDepth'
out vmx10-alpha vmx10-alpha 1280 720 deep '1280x720@30/1 codec=PA16 flags=Alpha,HighBitDepth'
out vmx-preview vmx 1280 720 preview '160x90@30/1 codec=BGRA'
back ref-uyvy uyvy 1280 720 'shape=1280x720@30/1 scan=.*Progressive' "$CLOSE"
back ref-1080 uyvy 1920 1080 'shape=1920x1080@30/1 scan=.*Progressive' "$CLOSE" --quality high
back ref-1080i uyvy-i 1920 1080 'shape=1920x1080@30/1 scan=.*InterlacedTff' "$CLOSE"
back ref-uyva uyva 1280 720 'shape=1280x720' "$CLOSE" --mode alpha
back ref-p216 p216 1280 720 'shape=1280x720' "$CLOSE"
back ref-pa16 pa16 1280 720 'shape=1280x720' "$CLOSE" --mode alpha
back ref-preview uyvy 1280 720 'shape=160x90' "$CLOSE" --preview

# libomtnet speaks no uncompressed video: it says so and shows nothing.
port=$((port + 1))
probe send --port $port --mode opaque --seconds 6 >"$FM_WORK/raw.ours" 2>&1 & a=$!; PIDS="$PIDS $a"
until_line "$FM_WORK/raw.ours" '^ready' || true
reference receive "omt://127.0.0.1:$port" 3 bgra >"$FM_WORK/raw.theirs" 2>&1 || true
wait $a || true
echo "NOTE uncompressed BGRA to the reference: $(grep '^received' "$FM_WORK/raw.theirs" | cut -c1-60)"

# The discovery server of libomtnet, with our announcement in it.
cat >"$OMT_STORAGE_PATH/settings.xml" <<X
<?xml version="1.0" encoding="utf-8"?><Settings><DiscoveryServer>omt://127.0.0.1:6399</DiscoveryServer></Settings>
X
reference directory 6399 14 >"$FM_WORK/directory" 2>&1 & PIDS="$PIDS $!"
until_line "$FM_WORK/directory" '^ready' || true
probe send --port 6470 --name Listed --directory 6399 --seconds 11 >"$FM_WORK/listed.ours" 2>&1 & a=$!; PIDS="$PIDS $a"
until_line "$FM_WORK/listed.ours" '^ready' || true
reference receive "$(sed -n 's/^ready name=//p' "$FM_WORK/listed.ours")" 7 bgra >"$FM_WORK/listed.theirs" 2>&1 || true
wait $a || true
want "by name from libomtnet's discovery server" "$FM_WORK/listed.theirs" "$MANY" "$CLOSE" 'sender=FreeMix'
rm -f "$OMT_STORAGE_PATH/settings.xml"

# DNS-SD, if multicast works on this loopback.
if ! avahi-browse -at >/dev/null 2>&1; then
    echo "SKIP DNS-SD: no Avahi here: $(tail -1 "$FM_WORK/avahi")"
else
    probe send --port 6480 --name Heard --announce --seconds 14 >"$FM_WORK/heard.ours" 2>&1 & a=$!; PIDS="$PIDS $a"
    until_line "$FM_WORK/heard.ours" '^ready' || true
    sleep 2
    avahi-browse -trp _omt._tcp >"$FM_WORK/browse" 2>&1 || true
    grep '^=' "$FM_WORK/browse" | head -2 || true
    reference receive "$(sed -n 's/^ready name=//p' "$FM_WORK/heard.ours")" 7 bgra >"$FM_WORK/heard.theirs" 2>&1 || true
    wait $a || true
    want "by name over DNS-SD on loopback" "$FM_WORK/heard.theirs" "$MANY" "$CLOSE" 'sender=FreeMix'
fi
[ "$bad" -eq 0 ] || { find "$OMT_STORAGE_PATH" -name '*.txt' -exec tail -n 25 {} + 2>/dev/null | tail -40; }
[ "$bad" -eq 0 ] || fail "$bad check(s)"
echo "PASS all"
