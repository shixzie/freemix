# Shared by vmix_compat.sh and vmix_daemon.sh, which source it from blood/:
# Bitfocus Companion's vMix module at a fixed commit, and a fixed Node for it.
MODULE=8fa0c8f2de167295d0dedc83e6e0e300a5d78a45
NODE=v22.24.0
case "$(uname -m)" in # the sums are those of Node's own SHASUMS256.txt
    x86_64) NODE_CPU=x64 NODE_SHA=d97f6cf3dcda8aac8401ffc168b0e6b6debb387a10816752e40e4bc88de33fa2 ;;
    aarch64) NODE_CPU=arm64 NODE_SHA=2c80687029b236cb3db838be270e061391b6cee0bf32ac9aa303a3f15c405152 ;;
    *) echo "NEEDS x86-64 or arm64, for Node"; exit 77 ;;
esac
REF="$FM_WORK/ref"

fail() { echo "FAIL $1"; exit 1; }

. tools/e2e/present.sh
# install_tools COMMAND...: they must be here. It installs nothing any more.
install_tools() {
    missing=""
    for tool in "$@"; do command -v "$tool" >/dev/null || missing="$missing $tool"; done
    [ -n "$missing" ] || return 0
    packages=$(printf '%s\n' $missing | sed 's/^xz$/xz-utils/; s/^ffprobe$/ffmpeg/; s/^ps$/procps/' | sort -u)
    # shellcheck disable=SC2086
    lacks_packages $packages
}

# Leaves the fixed Node in PATH.
install_node() {
    mkdir -p "$REF/node" "$FM_WORK/home"
    curl -fsSL -m 300 "https://nodejs.org/dist/$NODE/node-$NODE-linux-$NODE_CPU.tar.xz" -o "$REF/node.txz" || fail "fetching Node"
    echo "$NODE_SHA  $REF/node.txz" | sha256sum -c - >/dev/null || fail "Node is not the expected file"
    tar -xJf "$REF/node.txz" -C "$REF/node" --strip-components=1
    PATH="$REF/node/bin:$PATH"
    export PATH HOME="$FM_WORK/home"
}

# Leaves the module in $REF/module/dist and its Node in PATH.
install_companion() {
    want_peer companion ok-$MODULE
    install_node
    mkdir -p "$REF/module"
    cp -R "$FM_PEERS/companion/module/." "$REF/module/"
    echo "clients: Python $(python3 -c 'import platform; print(platform.python_version())') standard library; Companion vMix module $(node -p "require('$REF/module/package.json').version") at $MODULE under Node $(node -v)"
}
