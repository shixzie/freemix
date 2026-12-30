# Shared by vmix_compat.sh and vmix_daemon.sh, which source it from blood/:
# Bitfocus Companion's vMix module at a fixed commit, and a fixed Node for it. tools/ci/peers.sh fetched both.
MODULE=8fa0c8f2de167295d0dedc83e6e0e300a5d78a45
REF="$FM_WORK/ref"

fail() { echo "FAIL $1"; exit 1; }

. tools/e2e/present.sh
# need_tools COMMAND...: they must be here.
need_tools() {
    missing=""
    for tool in "$@"; do command -v "$tool" >/dev/null || missing="$missing $tool"; done
    [ -n "$missing" ] || return 0
    packages=$(printf '%s\n' $missing | sed 's/^xz$/xz-utils/; s/^ffprobe$/ffmpeg/; s/^ps$/procps/' | sort -u)
    # shellcheck disable=SC2086
    lacks_packages $packages
}

# Leaves the fixed Node in PATH.
use_node() {
    peer_file node node.tar.xz
    mkdir -p "$REF/node" "$FM_WORK/home"
    tar -xJf "$PEER_FILE" -C "$REF/node" --strip-components=1
    PATH="$REF/node/bin:$PATH"
    export PATH HOME="$FM_WORK/home"
}

# Leaves the module in $REF/module/dist and its Node in PATH.
use_companion() {
    want_peer companion ok-$MODULE
    use_node
    mkdir -p "$REF/module"
    cp -R "$FM_PEERS/companion/module/." "$REF/module/"
    echo "clients: Python $(python3 -c 'import platform; print(platform.python_version())') standard library; Companion vMix module $(node -p "require('$REF/module/package.json').version") at $MODULE under Node $(node -v)"
}
