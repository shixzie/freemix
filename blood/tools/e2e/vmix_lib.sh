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

# install_tools COMMAND...: what is missing, from the packages of this system.
install_tools() {
    missing=""
    for tool in "$@"; do command -v "$tool" >/dev/null || missing="$missing $tool"; done
    [ -n "$missing" ] || return 0
    packages=$(printf '%s\n' $missing | sed 's/^xz$/xz-utils/; s/^ffprobe$/ffmpeg/; s/^ps$/procps/' | sort -u)
    # shellcheck disable=SC2086
    { apt-get -o DPkg::Lock::Timeout=180 update -qq && apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends $packages ca-certificates; } \
        >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "installing$missing"; }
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
    install_node
    mkdir -p "$REF/module"
    curl -fsSL -m 120 "https://codeload.github.com/bitfocus/companion-module-studiocoast-vmix/tar.gz/$MODULE" -o "$REF/module.tgz" || fail "fetching the Companion module"
    tar -xzf "$REF/module.tgz" -C "$REF/module" --strip-components=1
    # Its own versions, without its test tools, and without running anything of theirs.
    (cd "$REF/module" && rm -f yarn.lock && node -e '
        const p = JSON.parse(require("fs").readFileSync("package.json"))
        const pin = { "@companion-module/base": "2.1.3", "@distdev/vmix-utils": "1.3.1", "companion-module-utils": "0.4.0", lodash: "4.18.1", xml2js: "0.6.2" }
        require("fs").writeFileSync("package.json", JSON.stringify({ name: p.name, version: p.version, type: p.type, private: true, dependencies: { ...pin, typescript: "5.8.3" } }))
    ' && npm install --ignore-scripts --no-audit --no-fund --before=2026-12-20 && { node node_modules/typescript/bin/tsc -p tsconfig.build.json --noCheck || [ -f dist/tcp.js ]; }) \
        >"$FM_WORK/npm.log" 2>&1 || { tail -20 "$FM_WORK/npm.log"; fail "building the Companion module"; }
    echo "clients: Python $(python3 -c 'import platform; print(platform.python_version())') standard library; Companion vMix module $(node -p "require('$REF/module/package.json').version") at $MODULE under Node $(node -v)"
}
