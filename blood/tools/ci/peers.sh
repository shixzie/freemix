#!/bin/sh
# Fetches the programs of others that some scripts of tools/e2e compare FreeMix with and that are no Debian package.
#   sh tools/ci/peers.sh NAME...      from blood/. Without a name it lists them.
# Only a person or the making of a machine starts this. No test does: a script that misses a peer says "NEEDS ... `sh tools/ci/peers.sh
# NAME`" and ends with 77. Nothing here installs a Debian package on this machine; what a recipe needs for itself it names.
# Everything goes to $FM_PEERS (/var/tmp/fm-peers), but where a script has looked in another folder until now.
set -eu
[ -d tools/e2e ] || { echo "run this from blood/"; exit 2; }
fail() { echo "FAIL $1"; exit 1; }
need() { for tool in "$@"; do command -v "$tool" >/dev/null || fail "$PEER needs $tool"; done; }
. tools/e2e/present.sh
WORK=$(mktemp -d)
trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM
quietly() { "$@" >"$WORK/log" 2>&1 || { tail -20 "$WORK/log"; fail "$PEER: $1"; }; }
# npm_into FOLDER PACKAGE@VERSION...: no install script of theirs runs, and nothing newer than the day we looked is taken.
npm_into() {
    need npm; mkdir -p "$1"; echo '{"private":true}' >"$1/package.json"; into=$1; shift
    (cd "$into" && quietly npm install --ignore-scripts --no-audit --no-fund --before=2026-12-20 "$@")
}
fresh() { rm -rf "$FM_PEERS/$1"; mkdir -p "$FM_PEERS/$1"; }

pptx() { # Debian has no package of python-pptx.
    fresh pptx; quietly /usr/bin/python3 -m pip install --target "$FM_PEERS/pptx" python-pptx==1.0.2
}
otio() {
    fresh otio; quietly python3 -m venv "$FM_PEERS/otio"
    quietly "$FM_PEERS/otio/bin/pip" install --disable-pip-version-check --only-binary :all: --require-hashes -r tools/e2e/otio_requirements.txt
}
mcp() { # the official MCP clients; the Inspector needs a newer Node than Debian has
    ts1=1.32.3 ts2=2.6.0 py=2.4.1 inspector=2.20.0 node=24.24.0
    case "$(uname -sm)" in
        'Linux x86_64') host=node-linux-x64 ;;
        'Linux aarch64') host=node-linux-arm64 ;;
        'Darwin arm64') host=node-darwin-arm64 ;;
        'Darwin x86_64') host=node-darwin-x64 ;;
        *) fail "no pinned Node for $(uname -sm)" ;;
    esac
    fresh mcp; D="$FM_PEERS/mcp"
    npm_into "$D/js" "@modelcontextprotocol/sdk@$ts1" "@modelcontextprotocol/client@$ts2"
    npm_into "$D/inspector" "@modelcontextprotocol/inspector@$inspector" "$host@$node"
    ln -s "inspector/node_modules/$host/bin/node" "$D/node"
    quietly python3 -m pip install --only-binary :all: --target "$D/py" "mcp==$py"
    : >"$D/ready-$ts1-$ts2-$py-$inspector-$node"
}
node_vmix() {
    fresh node-vmix; npm_into "$FM_PEERS/node-vmix" node-vmix@1.7.1 vmix-js-utils@4.0.19
    grep -q '"version": "1.7.1"' "$FM_PEERS/node-vmix/node_modules/node-vmix/package.json" || fail "node-vmix is not the version we know"
}
companion() { # Bitfocus Companion's vMix module at a fixed commit, built with the Node that vmix_lib.sh names
    need curl tar; fresh companion
    commit=$(sed -n 's/^MODULE=//p' tools/e2e/vmix_lib.sh); at="$FM_PEERS/companion/module"; mkdir "$at"
    quietly curl -fsSL -m 120 "https://codeload.github.com/bitfocus/companion-module-studiocoast-vmix/tar.gz/$commit" -o "$WORK/module.tgz"
    tar -xzf "$WORK/module.tgz" -C "$at" --strip-components=1
    quietly env FM_WORK="$WORK" FM_BIN=- sh -euc '
        . tools/e2e/vmix_lib.sh; install_node; cd "$1"; rm -f yarn.lock
        # Its own versions, without its test tools, and without running anything of theirs.
        node -e "
            const p = JSON.parse(require(\"fs\").readFileSync(\"package.json\"))
            const pin = { \"@companion-module/base\": \"2.1.3\", \"@distdev/vmix-utils\": \"1.3.1\", \"companion-module-utils\": \"0.4.0\", lodash: \"4.18.1\", xml2js: \"0.6.2\" }
            require(\"fs\").writeFileSync(\"package.json\", JSON.stringify({ name: p.name, version: p.version, type: p.type, private: true, dependencies: { ...pin, typescript: \"5.8.3\" } }))"
        npm install --ignore-scripts --no-audit --no-fund --before=2026-12-20
        node node_modules/typescript/bin/tsc -p tsconfig.build.json --noCheck || [ -f dist/tcp.js ]' sh "$at"
    : >"$FM_PEERS/companion/ok-$commit"
}
assemblyscript() {
    version=$(sed -n 's/^ASSEMBLYSCRIPT=//p' tools/e2e/wasm_tools.sh)
    fresh "assemblyscript-$version"; npm_into "$FM_PEERS/assemblyscript-$version" "assemblyscript@$version"
}
isf_js() { # the renderer of ISF's authors, for isf_reference.sh
    need curl tar; lock=tools/e2e/isf_renderer.lock; of() { sed -n "s/^$1 //p" $lock; }
    version=$(of version); name=interactive-shader-format; [ "$version" != - ] || fail "nobody has pinned a version in $lock yet"
    fresh isf-js; at="$FM_PEERS/isf-js"
    quietly curl -fsSL -m 120 "https://registry.npmjs.org/$name/-/$name-$version.tgz" -o "$WORK/isf.tgz"
    echo "$(of archive-sha256)  $WORK/isf.tgz" | sha256sum --quiet -c - || fail "the archive is not the one of $lock"
    tar -xzOf "$WORK/isf.tgz" "$(of build)" >"$WORK/isf.js" || fail "$PEER: no $(of build) in the archive"
    echo "$(of build-sha256)  $WORK/isf.js" | sha256sum --quiet -c - || fail "the build is not the one of $lock"
    mv "$WORK/isf.js" "$at/build.js"
}
wasm_spec() { # the official test suite of WebAssembly, at the tags that wasm_spec.py names
    fresh wasm-spec
    python3 - "$FM_PEERS/wasm-spec" <<'P' || fail "wasm-spec"
import ast, pathlib, sys, urllib.request
tree, out = ast.parse(open("tools/e2e/wasm_spec.py").read()), pathlib.Path(sys.argv[1])
names = {}
for node in tree.body:
    if isinstance(node, ast.Assign) and node.targets[0].id in ("V1", "V2", "BULK"):
        names[node.targets[0].id] = eval(compile(ast.Expression(node.value), "wasm_spec.py", "eval"))
for tag, group in (("wg-1.0", "V1"), ("wg-2.0", "V2"), ("master", "BULK")):
    (out / tag).mkdir()
    for name in names[group]:
        url = "https://raw.githubusercontent.com/WebAssembly/%s/%s/test/core/%s.wast" % ("bulk-memory-operations" if tag == "master" else "spec", tag, name)
        (out / tag / (name + ".wast")).write_bytes(urllib.request.urlopen(url, timeout=60).read())
(out / "complete").touch()
P
}
ltc_tools() { # the sources only; tools/e2e/ltc_tools.sh builds them
    need git; D=/root/ltc-tools; mkdir -p "$D" || fail "$D cannot be made: this one needs root"
    [ -d "$D/src/.git" ] || { rm -rf "$D/src"; quietly git clone -q --depth 1 --branch v0.7.0 https://github.com/x42/ltc-tools "$D/src"; }
    [ -d "$D/libltc/.git" ] || { rm -rf "$D/libltc"; quietly git clone -q --depth 1 --branch v1.3.2 https://github.com/x42/libltc "$D/libltc"; }
}
mtc_tools() { # mido (MIT) and python-rtmidi; timecode_tools by Jeff Mikels at a fixed commit
    need git; D=/root/mtc-tools; mkdir -p "$D/lib" || fail "$D cannot be made: this one needs root"
    quietly python3 -m pip install --upgrade --target "$D/lib" mido==1.3.3 timecode==1.4.1 python-rtmidi==1.5.8
    [ -d "$D/src/.git" ] || { rm -rf "$D/src"; quietly git clone -q https://github.com/jeffmikels/timecode_tools "$D/src"; }
    quietly git -C "$D/src" checkout -q b420a8d497376cf84beb499a39fc5970d9f14c25
    cp "$D/src/tools.py" "$D/lib/mtc_reference.py"
}
guest_kernel() { # Debian's kernel, unpacked beside the system and not installed
    need apt-get dpkg-deb depmod; K="${FM_KERNEL_DIR:-/var/tmp/fm-guest-kernel}"; rm -rf "$K"; mkdir -p "$K"
    P=$(apt-cache depends linux-image-amd64 | sed -n 's/.*Depends: \(linux-image-[0-9][^ ]*\)$/\1/p' | head -1)
    [ -n "$P" ] || fail "no kernel package is known here; apt-get update brings the lists"
    (cd "$K" && quietly apt-get download "$P" && dpkg-deb -x ./*.deb . && rm -f ./*.deb) || fail "the kernel package $P"
    V=$(ls "$K"/usr/lib/modules 2>/dev/null || ls "$K"/lib/modules)
    [ -d "$K/lib/modules" ] || ln -s usr/lib "$K/lib"
    depmod -b "$K" "$V" || fail "depmod"
    echo "$V" >"$K/ok"
}
old_kernel() { # Linux 5.4 of Ubuntu 20.04, and a system with the oldest C library that FreeMix promises
    need curl gzip; [ "$(id -u)" = 0 ] || fail "old-kernel needs root, to keep the owners of the files"
    fresh old-kernel; base=http://archive.ubuntu.com/ubuntu
    curl -fsS "$base/dists/focal/main/binary-amd64/Packages.gz" | gzip -dc >"$WORK/index" || fail "the package list of Ubuntu 20.04"
    python3 - "$WORK/index" >"$WORK/which" <<'P' || fail "no 5.4 kernel in Ubuntu 20.04"
import re, sys
for block in open(sys.argv[1], encoding="utf-8").read().split("\n\n"):
    f = dict(re.findall(r"^([A-Za-z0-9-]+): (.*)$", block, re.M))
    if re.fullmatch(r"linux-image-5\.4\.0-\d+-generic", f.get("Package", "")):
        print(f["Filename"], f["SHA256"])
        break
else:
    sys.exit(1)
P
    read -r file sum <"$WORK/which"
    quietly curl -fsS "$base/$file" -o "$FM_PEERS/old-kernel/kernel.deb"
    echo "$sum  $FM_PEERS/old-kernel/kernel.deb" | sha256sum --quiet -c - || fail "the kernel has another SHA-256"
    mkdir "$WORK/system"; quietly python3 -B tools/e2e/pull_image.py docker.io/library/almalinux:9 "$WORK/system"
    tar -cpf "$WORK/system.tar" -C "$WORK/system" . && mv "$WORK/system.tar" "$FM_PEERS/old-kernel/system.tar"
}
root() { # SUITE SCRIPT: a Debian or Ubuntu of its own for the scripts that source forky_root.sh, with the packages that SCRIPT names
    need debootstrap; [ "$(id -u)" = 0 ] || fail "$PEER needs root"
    ROOT=/var/tmp/fm-$1; rm -rf --one-file-system "$ROOT"
    packages=$(sed -n 's/^install_desktop //p' "tools/e2e/$2"); [ -n "$packages" ] || fail "$2 names no packages"
    case $1 in
        noble) set -- noble http://archive.ubuntu.com/ubuntu --components=main,universe ;;
        *) set -- "$1" http://deb.debian.org/debian --components=main ;;
    esac
    quietly debootstrap --variant=minbase --include=ca-certificates "$3" "$1" "$ROOT" "$2"
    # shellcheck disable=SC2086
    quietly chroot "$ROOT" env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $packages
    : >"$ROOT/ready"
}

[ $# -gt 0 ] || { echo "pptx otio mcp node-vmix companion assemblyscript isf-js wasm-spec ltc-tools mtc-tools guest-kernel old-kernel omt root-forky root-noble"; exit 0; }
for PEER in "$@"; do
    case "$PEER" in
        pptx | otio | mcp | companion) "$PEER" ;;
        node-vmix) node_vmix ;;
        assemblyscript*) assemblyscript ;;
        isf-js) isf_js ;;
        wasm-spec) wasm_spec ;;
        ltc-tools) ltc_tools ;;
        mtc-tools) mtc_tools ;;
        guest-kernel) guest_kernel ;;
        old-kernel) old_kernel ;;
        omt) sh tools/ci/peers_omt.sh ;;
        root-forky) root forky portal_wlroots.sh ;;
        root-noble) root noble pipewire_old.sh ;;
        *) fail "there is no peer $PEER; without a name this lists them" ;;
    esac
    echo "ok: $PEER"
done
