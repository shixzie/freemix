# Sourced by omt_*.sh, from blood/. Builds libvmx, libomtnet and the reference
# peer once for each version of them, then runs the caller again in a network
# namespace of its own, since libomtnet listens on every address: nothing
# outside can see it. Needs root, and the network to fetch and build.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
OMT_VMX=31724bb96530325a989bc157c8e07538d6f1c4db
OMT_NET=27aa7ee00ec7cf237a83911c7f9a13e260941e0f
OMT_SDK=8.0.404
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1 HOME="$FM_WORK" DOTNET_ROOT="${DOTNET_ROOT:-/var/tmp/fm-dotnet}"
OMT_KEY=$(cat tools/e2e/omt_lib.sh tools/e2e/omt_reference/* | sha256sum | cut -c1-16)
REF="/var/tmp/fm-omt-$OMT_KEY"
# libvmx has one codec for each processor. The flags are those of its build/buildlinuxx64.sh and build/buildlinuxarm64.sh.
case "$(uname -m)" in
    x86_64) OMT_FLAGS="-mlzcnt -mavx2 -mbmi" OMT_CODEC="vmxcodec_x86.cpp vmxcodec_avx2.cpp" ;;
    aarch64) OMT_FLAGS="" OMT_CODEC="vmxcodec_arm.cpp" ;;
    *) echo "NEEDS x86-64 or arm64, for libvmx"; exit 77 ;;
esac
omt_fail() { echo "FAIL $1"; exit 1; }

omt_tools() {
    missing=""
    for tool in clang++ curl unshare ip avahi-daemon avahi-browse avahi-publish-service dbus-daemon python3; do command -v $tool >/dev/null || missing="$missing $tool"; done
    if [ -n "$missing" ] || ! ls /usr/lib/*/libavahi-client.so.3 >/dev/null 2>&1; then
        echo "installing for:$missing"
        { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends clang curl iproute2 util-linux avahi-daemon \
            avahi-utils libavahi-client3 dbus ca-certificates; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; omt_fail "apt-get"; }
    fi
}

omt_build() {
    [ ! -e "$REF/done" ] || { echo "PASS reference peer (built before)"; return 0; }
    rm -rf "$REF"; mkdir -p "$REF"
    for pair in "libvmx $OMT_VMX" "libomtnet $OMT_NET"; do
        set -- $pair
        curl -fsSL -m 120 "https://codeload.github.com/openmediatransport/$1/tar.gz/$2" -o "$REF/$1.tgz" || omt_fail "fetching $1"
        mkdir -p "$REF/$1" && tar -xzf "$REF/$1.tgz" -C "$REF/$1" --strip-components=1
    done
    if [ ! -e /proc/net/if_inet6 ]; then
        # libomtnet opens only IPv6 sockets that also take IPv4. Without IPv6 in
        # the kernel they must be IPv4 ones. Nothing else of it is changed.
        echo "NOTE no IPv6 in this kernel: libomtnet's sockets changed to IPv4"
        sed -i -e 's/new Socket(AddressFamily.InterNetworkV6/new Socket(AddressFamily.InterNetwork/' -e 's/IPAddress.IPv6Any/IPAddress.Any/' \
            -e '/SocketOptionName.IPv6Only/d' -e 's/s.BeginConnect(next,/s.BeginConnect(next.IsIPv4MappedToIPv6 ? next.MapToIPv4() : next,/' "$REF/libomtnet/src/OMTSend.cs" "$REF/libomtnet/src/OMTMultiConnectSocket.cs"
    fi
    sources=""
    for file in $OMT_CODEC vmxcodec.cpp; do sources="$sources $REF/libvmx/src/$file"; done
    # shellcheck disable=SC2086
    clang++ -O3 -std=c++17 -fdeclspec -fPIC $OMT_FLAGS -shared $sources -o "$REF/libvmx.so" >"$FM_WORK/vmx.log" 2>&1 || { tail -20 "$FM_WORK/vmx.log"; omt_fail "building libvmx"; }
    clang++ -O2 -std=c++17 -fdeclspec -I"$REF/libvmx/src" tools/e2e/omt_reference/decode.cpp "$REF/libvmx.so" -Wl,-rpath,"$REF" -o "$REF/decode" \
        >"$FM_WORK/decode.log" 2>&1 || { tail -20 "$FM_WORK/decode.log"; omt_fail "building the stream check"; }
    if [ ! -x "$DOTNET_ROOT/dotnet" ]; then
        curl -fsSL -m 60 https://dot.net/v1/dotnet-install.sh -o "$REF/dotnet-install.sh" || omt_fail "fetching the .NET installer"
        bash "$REF/dotnet-install.sh" --version $OMT_SDK --install-dir "$DOTNET_ROOT" --no-path >"$FM_WORK/dotnet.log" 2>&1 \
            || { tail -5 "$FM_WORK/dotnet.log"; omt_fail "installing .NET"; }
    fi
    "$DOTNET_ROOT/dotnet" build "$REF/libomtnet/libomtnet.csproj" -c Release -f netstandard2.0 -o "$REF/net" >"$FM_WORK/net.log" 2>&1 \
        || { tail -20 "$FM_WORK/net.log"; omt_fail "building libomtnet"; }
    cp -r tools/e2e/omt_reference "$REF/peer"
    "$DOTNET_ROOT/dotnet" build "$REF/peer/omt_reference.csproj" -c Release -p:OmtNet="$REF/net/libomtnet.dll" -o "$REF/bin" >"$FM_WORK/peer.log" 2>&1 \
        || { grep -m5 error "$FM_WORK/peer.log"; omt_fail "building the reference peer"; }
    cp "$REF/libvmx.so" "$REF/bin/"
    # libomtnet asks for the name that only the development package has.
    ln -sf "$(ls /usr/lib/*/libdl.so.2 /lib/*/libdl.so.2 2>/dev/null | head -1)" "$REF/bin/libdl.so"
    touch "$REF/done"
    echo "PASS built libvmx and libomtnet, .NET $("$DOTNET_ROOT/dotnet" --version)"
}

# omt_inside: loopback, one address that is not loopback, and an Avahi of our
# own. On Linux libomtnet aborts unless it can reach Avahi, whatever it is told.
omt_inside() {
    PIDS=""
    trap omt_stop EXIT
    trap 'exit 1' INT TERM
    ip link set lo up
    ip link set lo multicast on 2>/dev/null || true
    ip link add omt0 type dummy 2>/dev/null && ip addr add 10.77.0.1/24 dev omt0 && ip link set omt0 up multicast on || true
    ip route add 224.0.0.0/4 dev lo 2>/dev/null || true
    export LD_LIBRARY_PATH="$REF/bin" OMT_STORAGE_PATH="$FM_WORK/omt" REF
    mkdir -p "$OMT_STORAGE_PATH"
    mount -t tmpfs tmpfs /run 2>/dev/null && mkdir -p /run/dbus /run/avahi-daemon
    dbus-daemon --system --nofork --nopidfile >"$FM_WORK/dbus" 2>&1 & PIDS="$PIDS $!"
    sleep 1
    avahi-daemon --no-drop-root --no-rlimits --no-chroot >"$FM_WORK/avahi" 2>&1 & PIDS="$PIDS $!"
    sleep 3
}
omt_stop() { for p in $PIDS; do kill "$p" 2>/dev/null || true; done; for p in $PIDS; do wait "$p" 2>/dev/null || true; done; PIDS=""; }
