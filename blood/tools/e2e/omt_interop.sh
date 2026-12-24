#!/bin/sh
# FreeMix's OMT hub against OMT's own code, libomtnet with libvmx, both built
# here from GitHub at fixed commits. Real sockets on loopback, both ways.
# Everything runs in a network namespace of its own, since libomtnet listens on
# every address: nothing outside this script can see it.
# Needs root, freemix-omt-probe in $FM_BIN, and the network to fetch and build.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
VMX=31724bb96530325a989bc157c8e07538d6f1c4db
NET=27aa7ee00ec7cf237a83911c7f9a13e260941e0f
SDK=8.0.404
REF="$FM_WORK/ref"
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1 HOME="$FM_WORK"
fail() { echo "FAIL $1"; exit 1; }

if [ "${1:-}" != inside ]; then
    [ -x "$FM_BIN/freemix-omt-probe" ] || fail "freemix-omt-probe is not built"
    mkdir -p "$REF"
    missing=""
    for tool in clang++ curl unshare ip avahi-daemon avahi-browse avahi-publish-service dbus-daemon; do command -v $tool >/dev/null || missing="$missing $tool"; done
    if [ -n "$missing" ] || ! ls /usr/lib/*/libavahi-client.so.3 >/dev/null 2>&1; then
        echo "installing for:$missing"
        { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends clang curl iproute2 util-linux avahi-daemon \
            avahi-utils libavahi-client3 dbus ca-certificates; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "apt-get"; }
    fi
    for pair in "libvmx $VMX" "libomtnet $NET"; do
        set -- $pair
        curl -fsSL -m 120 "https://codeload.github.com/openmediatransport/$1/tar.gz/$2" -o "$REF/$1.tgz" || fail "fetching $1"
        mkdir -p "$REF/$1" && tar -xzf "$REF/$1.tgz" -C "$REF/$1" --strip-components=1
    done
    if [ ! -e /proc/net/if_inet6 ]; then
        # libomtnet opens only IPv6 sockets that also take IPv4. Without IPv6 in
        # the kernel they must be IPv4 ones. Nothing else of it is changed.
        echo "NOTE no IPv6 in this kernel: libomtnet's sockets changed to IPv4"
        sed -i -e 's/new Socket(AddressFamily.InterNetworkV6/new Socket(AddressFamily.InterNetwork/' -e 's/IPAddress.IPv6Any/IPAddress.Any/' \
            -e '/SocketOptionName.IPv6Only/d' -e 's/s.BeginConnect(next,/s.BeginConnect(next.IsIPv4MappedToIPv6 ? next.MapToIPv4() : next,/' "$REF/libomtnet/src/OMTSend.cs" "$REF/libomtnet/src/OMTMultiConnectSocket.cs"
    fi
    # The commands of libvmx/build/buildlinuxx64.sh.
    clang++ -O3 -std=c++17 -fdeclspec -fPIC -mlzcnt -mavx2 -mbmi -shared "$REF/libvmx/src/vmxcodec_x86.cpp" "$REF/libvmx/src/vmxcodec_avx2.cpp" \
        "$REF/libvmx/src/vmxcodec.cpp" -o "$REF/libvmx.so" >"$FM_WORK/vmx.log" 2>&1 || { tail -20 "$FM_WORK/vmx.log"; fail "building libvmx"; }
    clang++ -O2 -std=c++17 -fdeclspec -I"$REF/libvmx/src" tools/e2e/omt_reference/decode.cpp "$REF/libvmx.so" -Wl,-rpath,"$REF" -o "$REF/decode" \
        >"$FM_WORK/decode.log" 2>&1 || { tail -20 "$FM_WORK/decode.log"; fail "building the stream check"; }
    "$FM_BIN/freemix-omt-probe" streams >"$FM_WORK/streams" || fail "making streams"
    "$REF/decode" <"$FM_WORK/streams" || fail "libvmx decodes FreeMix's streams to other pictures"
    echo "PASS libvmx and FreeMix decode FreeMix's streams to the same bytes"
    if [ ! -x "${DOTNET_ROOT:-/var/tmp/fm-dotnet}/dotnet" ]; then
        curl -fsSL -m 60 https://dot.net/v1/dotnet-install.sh -o "$REF/dotnet-install.sh" || fail "fetching the .NET installer"
        bash "$REF/dotnet-install.sh" --version $SDK --install-dir /var/tmp/fm-dotnet --no-path >"$FM_WORK/dotnet.log" 2>&1 \
            || { tail -5 "$FM_WORK/dotnet.log"; fail "installing .NET"; }
    fi
    export DOTNET_ROOT="${DOTNET_ROOT:-/var/tmp/fm-dotnet}"
    "$DOTNET_ROOT/dotnet" build "$REF/libomtnet/libomtnet.csproj" -c Release -f netstandard2.0 -o "$REF/net" >"$FM_WORK/net.log" 2>&1 \
        || { tail -20 "$FM_WORK/net.log"; fail "building libomtnet"; }
    cp -r tools/e2e/omt_reference "$REF/peer"
    "$DOTNET_ROOT/dotnet" build "$REF/peer/omt_reference.csproj" -c Release -p:OmtNet="$REF/net/libomtnet.dll" -o "$REF/bin" >"$FM_WORK/peer.log" 2>&1 \
        || { grep -m5 error "$FM_WORK/peer.log"; fail "building the reference peer"; }
    cp "$REF/libvmx.so" "$REF/bin/"
    # libomtnet asks for the name that only the development package has.
    ln -sf "$(ls /usr/lib/*/libdl.so.2 /lib/*/libdl.so.2 2>/dev/null | head -1)" "$REF/bin/libdl.so"
    echo "PASS built libvmx and libomtnet, .NET $("$DOTNET_ROOT/dotnet" --version)"
    exec unshare -n -m "$0" inside
fi

PIDS=""
stop() { for p in $PIDS; do kill "$p" 2>/dev/null || true; done; for p in $PIDS; do wait "$p" 2>/dev/null || true; done; PIDS=""; }
trap stop EXIT
trap 'exit 1' INT TERM
ip link set lo up
export LD_LIBRARY_PATH="$REF/bin" OMT_STORAGE_PATH="$FM_WORK/omt"
mkdir -p "$OMT_STORAGE_PATH"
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

# On Linux libomtnet aborts unless it can reach Avahi, whatever address it is
# given. This one answers on this namespace's loopback only.
ip link set lo multicast on 2>/dev/null || true
ip route add 224.0.0.0/4 dev lo 2>/dev/null || true
mount -t tmpfs tmpfs /run 2>/dev/null && mkdir -p /run/dbus /run/avahi-daemon
dbus-daemon --system --nofork --nopidfile >"$FM_WORK/dbus" 2>&1 & PIDS="$PIDS $!"
sleep 1
avahi-daemon --no-drop-root --no-rlimits --no-chroot >"$FM_WORK/avahi" 2>&1 & PIDS="$PIDS $!"
sleep 3
port=6410
# out NAME MODE WIDTH HEIGHT KIND PATTERN: FreeMix sends, the reference receives
out() {
    port=$((port + 1))
    probe send --port $port --mode "$2" --width "$3" --height "$4" --seconds 8 >"$FM_WORK/$1.ours" 2>&1 & a=$!; PIDS="$PIDS $a"
    until_line "$FM_WORK/$1.ours" '^ready' || { bad=$((bad + 1)); return 0; }
    reference receive "omt://127.0.0.1:$port" 5 "$5" >"$FM_WORK/$1.theirs" 2>&1 || true
    wait $a || true
    want "$1 (reference receives)" "$FM_WORK/$1.theirs" "$MANY" "$6" "$CLOSE" "$BLOCKS" "$TONE" 'sender=FreeMix'
    want "$1 (FreeMix sends)" "$FM_WORK/$1.ours" 'frames=[1-9][0-9]+ ' 'missed=0 receivers=[12] preview=true program=true'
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
