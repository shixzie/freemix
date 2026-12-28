# Sourced by omt_*.sh, from blood/. Finds libvmx, libomtnet and the reference peer, which tools/ci/peers.sh builds once for
# each version of them, then runs the caller again in a network namespace of its own, since libomtnet listens on every
# address: nothing outside can see it. Needs root.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
. tools/e2e/present.sh
export DOTNET_CLI_TELEMETRY_OPTOUT=1 DOTNET_NOLOGO=1 DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1 HOME="$FM_WORK" DOTNET_ROOT="$FM_PEERS/omt/dotnet"
# The files of tools/ci/peers.tsv name the versions.
OMT_KEY=$({ cat tools/e2e/omt_lib.sh tools/e2e/omt_reference/* tools/ci/peers_omt.sh; grep '^omt' tools/ci/peers.tsv; } | sha256sum | cut -c1-16)
REF="$FM_PEERS/omt/$OMT_KEY"
# libvmx has one codec for each processor. The flags are those of its build/buildlinuxx64.sh and build/buildlinuxarm64.sh.
case "$(uname -m)" in
    x86_64) OMT_FLAGS="-mlzcnt -mavx2 -mbmi" OMT_CODEC="vmxcodec_x86.cpp vmxcodec_avx2.cpp" ;;
    aarch64) OMT_FLAGS="" OMT_CODEC="vmxcodec_arm.cpp" ;;
    *) echo "NEEDS x86-64 or arm64, for libvmx"; exit 77 ;;
esac
omt_fail() { echo "FAIL $1"; exit 1; }

omt_tools() {
    want_root "for a network of its own"
    missing=""
    for tool in clang++ curl unshare ip avahi-daemon avahi-browse avahi-publish-service dbus-daemon python3; do command -v $tool >/dev/null || missing="$missing $tool"; done
    if [ -n "$missing" ] || ! ls /usr/lib/*/libavahi-client.so.3 >/dev/null 2>&1; then
        lacks_packages clang curl iproute2 util-linux avahi-daemon avahi-utils libavahi-client3 dbus ca-certificates
    fi
}

omt_build() {
    want_peer omt "$OMT_KEY/done"
    echo "PASS reference peer (built before)"
}

# omt_or_not: true if this machine has all that OMT needs. If not, $OMT_LACKS says what is missing, for the end of a script that can judge
# something without it.
omt_or_not() { OMT_LACKS=$(omt_tools; omt_build); }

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
