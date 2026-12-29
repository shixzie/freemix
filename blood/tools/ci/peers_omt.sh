#!/bin/sh
# Builds libvmx, libomtnet and the reference peer for the omt_*.sh scripts, once for each version of them, and .NET if it is not
# there. Started by tools/ci/peers.sh, never by a test. omt_lib.sh names the versions and the folder.
FM_WORK=$(mktemp -d); FM_BIN="${FM_BIN:--}"; export FM_WORK FM_BIN
trap 'rm -rf "$FM_WORK"' EXIT
. tools/e2e/omt_lib.sh
omt_tools
[ ! -e "$REF/done" ] || { echo "the reference peer is in $REF already"; exit 0; }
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
