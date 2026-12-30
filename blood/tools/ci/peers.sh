#!/bin/sh
# Fetches the programs and files of others that some scripts of tools/e2e compare FreeMix with and that are no Debian package.
#   sh tools/ci/peers.sh NAME...      from blood/. Without a name it lists them.
# Only a person or the making of a machine starts this. No test does: a script that misses a peer says "NEEDS ... `sh tools/ci/peers.sh
# NAME`" and ends with 77. Nothing here installs a Debian package on this machine; what a recipe needs for itself it names.
# Everything goes below $FM_PEERS (/var/tmp/fm-peers), caches and unfinished files too, and nothing is used before it is checked:
#   a file            the sum in tools/ci/peers.tsv, which the scripts compare again each time they use it
#   npm               the sums of all packages of the tree together, before the first one is unpacked
#   pip               the sums in a file of requirements (--require-hashes)
#   apt, debootstrap  the signature of the archive
#   a container image its digest, which covers every layer
set -eu
[ -d tools/e2e ] || { echo "run this from blood/"; exit 2; }
fail() { echo "FAIL $1"; exit 1; }
need() { for tool in "$@"; do command -v "$tool" >/dev/null || fail "$PEER needs $tool"; done; }
. tools/e2e/present.sh
case "$FM_PEERS" in /*) ;; *) fail "FM_PEERS must begin with /" ;; esac
RECIPES="pptx otio mcp node-vmix companion assemblyscript isf-js wasm-spec ltc-tools mtc-tools guest-kernel old-kernel omt root-forky root-noble"
TAB=$(printf '\t')
[ $# -gt 0 ] || { echo "$RECIPES" $(sed '/^#/d' tools/ci/peers.tsv | cut -f1 | sort -u) | tr ' ' '\n' | sort -u | tr '\n' ' '; echo; exit 0; }
umask 022 # some of it is read by servers that run as nobody
mkdir -p "$FM_PEERS"; trust_folder "$FM_PEERS"
# One at a time: two would empty each other's folders. What this starts does not keep the lock, for a build server may outlive it.
exec 9<"$FM_PEERS"
! command -v flock >/dev/null || flock -n 9 || fail "another peers.sh is at work in $FM_PEERS"
WORK=$(mktemp -d "$FM_PEERS/.work.XXXXXX")
trap 'rm -rf "$WORK"' EXIT
trap 'exit 130' INT TERM
mkdir "$WORK/home"; export HOME="$WORK/home" TMPDIR="$WORK" # npm, pip and dotnet keep their caches there
quietly() { "$@" >"$WORK/log" 2>&1 9<&- || { tail -20 "$WORK/log"; fail "$PEER: $1"; }; }
fresh() { rm -rf "${FM_PEERS:?}/$1"; mkdir -p "$FM_PEERS/$1"; }
# files PEER: what peers.tsv has for it on this system. A file that is there with its sum stays; another is fetched beside its place.
files() {
    got=""
    while IFS=$TAB read -r of system file sum url; do
        [ "$of" = "$1" ] || continue
        case "$system" in any | "$(uname -s)-$(uname -m)") ;; *) continue ;; esac
        got=1; to="$FM_PEERS/$1/$file"; mkdir -p "$FM_PEERS/$1"
        ! same_sum "$sum" "$to" || continue
        need curl
        quietly curl -fsSL --retry 2 -m 1800 -o "$WORK/part" "$url"
        same_sum "$sum" "$WORK/part" || fail "$url is not the file we know"
        mv "$WORK/part" "$to"
    done <tools/ci/peers.tsv
    [ -n "$got" ] || fail "no $1 is known for $(uname -sm)"
}
# npm_into FOLDER SUM PACKAGE@VERSION...: no install script of theirs runs, and nothing newer than the day we looked is taken.
# SUM is over the place, version and checksum of every package that npm would take, for all systems. Another npm may choose others, so it is
# always the one of the peer `node`.
node_of_ours() {
    [ ! -x "$WORK/node/bin/npm" ] || return 0
    files node; mkdir -p "$WORK/node"
    tar -xJf "$FM_PEERS/node/node.tar.xz" -C "$WORK/node" --strip-components=1
}
npm_into() {
    node_of_ours; need python3; mkdir -p "$1"; [ -e "$1/package.json" ] || echo '{"private":true}' >"$1/package.json"; into=$1 want=$2; shift 2
    (cd "$into" && PATH="$WORK/node/bin:$PATH" && quietly npm install --loglevel=error --package-lock-only --ignore-scripts --no-audit --no-fund --before=2026-12-20 "$@")
    tree=$(python3 -I - "$into/package-lock.json" <<'P'
import hashlib, json, sys
rows = sorted("%s %s %s" % (at, one["version"], one["integrity"]) for at, one in json.load(open(sys.argv[1]))["packages"].items() if at)
print(hashlib.sha256("\n".join(rows).encode()).hexdigest())
P
    ) || fail "$PEER: a package without a checksum"
    [ "$tree" = "$want" ] || fail "$PEER: npm would take other packages than those we know ($tree)"
    (cd "$into" && PATH="$WORK/node/bin:$PATH" && quietly npm ci --loglevel=error --ignore-scripts --no-audit --no-fund)
}
pip_into() { quietly python3 -m pip install --disable-pip-version-check --no-deps --only-binary :all: --require-hashes --target "$1" -r "$2"; } # FOLDER REQUIREMENTS

pptx() { fresh pptx; pip_into "$FM_PEERS/pptx" tools/ci/peers_pptx.txt; } # Debian has no package of python-pptx.
otio() {
    fresh otio; quietly python3 -m venv "$FM_PEERS/otio"
    quietly "$FM_PEERS/otio/bin/pip" install --disable-pip-version-check --only-binary :all: --require-hashes -r tools/e2e/otio_requirements.txt
}
mcp() { # the official MCP clients; the Inspector needs a newer Node than Debian has
    ts1=1.32.3 ts2=2.6.0 py=2.4.1 inspector=2.20.0 node=24.24.0
    fresh mcp; D="$FM_PEERS/mcp"; files mcp
    npm_into "$D/js" 895ccce7cbf9298f1c990462be8e3b88c1e5fd29b039bb509c9bd6eb205f41b0 "@modelcontextprotocol/sdk@$ts1" "@modelcontextprotocol/client@$ts2"
    npm_into "$D/inspector" e6436786b86ced334ec86e1f45000a7ed3169987bbd993ffed2bc39320a238e1 "@modelcontextprotocol/inspector@$inspector"
    tar -xzf "$D/node.tgz" -C "$D" --strip-components=2 package/bin/node
    [ "$("$D/node" --version)" = "v$node" ] || fail "mcp: the Node is not $node"
    pip_into "$D/py" tools/ci/peers_mcp.txt
    grep -q "^mcp==$py " tools/ci/peers_mcp.txt || fail "mcp: the requirements name another version than $py"
    : >"$D/ready-$ts1-$ts2-$py-$inspector-$node"
}
node_vmix() { fresh node-vmix; npm_into "$FM_PEERS/node-vmix" caf7b96e086f3838746566702682d2dd23b0e893dfa93d1cd15908383649e586 node-vmix@1.7.1 vmix-js-utils@4.0.19; }
companion() { # Bitfocus Companion's vMix module at a fixed commit, built with the Node that vmix_lib.sh uses
    fresh companion; files companion; node_of_ours
    commit=$(sed -n 's/^MODULE=//p' tools/e2e/vmix_lib.sh); at="$FM_PEERS/companion/module"; mkdir "$at"
    grep -q "/$commit\$" tools/ci/peers.tsv || fail "peers.tsv has another commit of Companion's module than vmix_lib.sh"
    tar -xzf "$FM_PEERS/companion/source.tgz" -C "$at" --strip-components=1
    old_path=$PATH; PATH="$WORK/node/bin:$PATH"
    rm -f "$at/yarn.lock"
    # Its own versions, without its test tools, and without running anything of theirs.
    (cd "$at" && node -e '
        const p = JSON.parse(require("fs").readFileSync("package.json"))
        const pin = { "@companion-module/base": "2.1.3", "@distdev/vmix-utils": "1.3.1", "companion-module-utils": "0.4.0", lodash: "4.18.1", xml2js: "0.6.2" }
        require("fs").writeFileSync("package.json", JSON.stringify({ name: p.name, version: p.version, type: p.type, private: true, dependencies: { ...pin, typescript: "5.8.3" } }))')
    npm_into "$at" b299d085c40208873920ce22bd73421a16a96875c3f2812360cf5ff3e8d1003b
    (cd "$at" && { node node_modules/typescript/bin/tsc -p tsconfig.build.json --noCheck >"$WORK/log" 2>&1 || [ -f dist/tcp.js ]; }) || { tail -20 "$WORK/log"; fail "companion: its build"; }
    PATH=$old_path
    : >"$FM_PEERS/companion/ok-$commit"
}
assemblyscript() {
    version=$(sed -n 's/^ASSEMBLYSCRIPT=//p' tools/e2e/wasm_tools.sh)
    fresh "assemblyscript-$version"; npm_into "$FM_PEERS/assemblyscript-$version" 19b1458c0a4a2c69ff3ab3a0be41b3522efc4d0650ab0e7136f8225bef21a12d "assemblyscript@$version"
}
isf_js() { # the renderer of ISF's authors, for isf_reference.sh
    need tar; lock=tools/e2e/isf_renderer.lock; of() { sed -n "s/^$1 //p" $lock; }
    version=$(of version); name=interactive-shader-format; [ "$version" != - ] || fail "nobody has pinned a version in $lock yet"
    fresh isf-js; files isf-js; at="$FM_PEERS/isf-js"
    grep -qF "$name-$version.tgz" tools/ci/peers.tsv || fail "peers.tsv has another version of $name than $lock"
    echo "$(of archive-sha256)  $at/isf.tgz" | sha256sum --quiet -c - || fail "the archive is not the one of $lock"
    tar -xzOf "$at/isf.tgz" "$(of build)" >"$WORK/isf.js" || fail "$PEER: no $(of build) in the archive"
    echo "$(of build-sha256)  $WORK/isf.js" | sha256sum --quiet -c - || fail "the build is not the one of $lock"
    mv "$WORK/isf.js" "$at/build.js"
}
wasm_spec() { # the official test suite of WebAssembly, at the tags that wasm_spec.py names
    fresh wasm-spec
    python3 -B - "$FM_PEERS/wasm-spec" <<'P' || fail "wasm-spec"
import ast, hashlib, pathlib, sys, urllib.request
SUM = "8f10622b1dfaf32652a14fed7624ad206cdc7619714437aef94b2a47509fa0fd"
tree, out = ast.parse(open("tools/e2e/wasm_spec.py").read()), pathlib.Path(sys.argv[1])
names, whole = {}, hashlib.sha256()
for node in tree.body:
    if isinstance(node, ast.Assign) and node.targets[0].id in ("V1", "V2", "BULK"):
        names[node.targets[0].id] = eval(compile(ast.Expression(node.value), "wasm_spec.py", "eval"))
for tag, group in (("wg-1.0", "V1"), ("wg-2.0", "V2"), ("master", "BULK")):
    (out / tag).mkdir()
    for name in names[group]:
        url = "https://raw.githubusercontent.com/WebAssembly/%s/%s/test/core/%s.wast" % ("bulk-memory-operations" if tag == "master" else "spec", tag, name)
        text = urllib.request.urlopen(url, timeout=60).read()
        whole.update(("%s/%s %s\n" % (tag, name, hashlib.sha256(text).hexdigest())).encode())
        (out / tag / (name + ".wast")).write_bytes(text)
if whole.hexdigest() != SUM:
    sys.exit("the suite is not the one we know: " + whole.hexdigest())
(out / "complete").touch()
P
}
ltc_tools() { # ltcgen and ltcdump of ltc-tools 0.7.0 (GPL-2) on libltc 1.3.2 (LGPL-3), both by Robin Gareus; Debian no longer has them
    need cc; echo '#include <sndfile.h>' | cc -E - >/dev/null 2>&1 || fail "ltc-tools needs the Debian package libsndfile1-dev"
    fresh ltc-tools; files ltc-tools; D="$FM_PEERS/ltc-tools"; mkdir "$D/bin" "$WORK/src" "$WORK/libltc"
    tar -xzf "$D/ltc-tools.tgz" -C "$WORK/src" --strip-components=1; tar -xzf "$D/libltc.tgz" -C "$WORK/libltc" --strip-components=1
    for tool in ltcgen ltcdump; do
        (cd "$WORK" && quietly cc -O2 -w '-DVERSION="0.7.0"' -Ilibltc/src -Isrc -o "$D/bin/$tool" "src/$tool.c" "src/common_$tool.c" src/ltcframeutil.c src/timecode.c \
            libltc/src/ltc.c libltc/src/decoder.c libltc/src/encoder.c libltc/src/timecode.c -lsndfile -lm)
    done
}
mtc_tools() { # mido and timecode (MIT), and timecode_tools by Jeff Mikels at a fixed commit
    fresh mtc-tools; files mtc-tools; D="$FM_PEERS/mtc-tools"
    pip_into "$D/lib" tools/ci/peers_mtc.txt
    mkdir "$WORK/src" "$WORK/timecode"
    tar -xzf "$D/timecode.tgz" -C "$WORK/timecode" --strip-components=1; cp -R "$WORK/timecode/timecode" "$D/lib/" # PyPI has no wheel of 1.4.1
    tar -xzf "$D/timecode_tools.tgz" -C "$WORK/src" --strip-components=1; cp "$WORK/src/tools.py" "$D/lib/mtc_reference.py"
}
guest_kernel() { # Debian's kernel, unpacked beside the system and not installed
    need apt-get dpkg-deb depmod; fresh guest-kernel; K="$FM_PEERS/guest-kernel"
    P=$(apt-cache depends linux-image-amd64 | sed -n 's/.*Depends: \(linux-image-[0-9][^ ]*\)$/\1/p' | head -1)
    [ -n "$P" ] || fail "no kernel package is known here; apt-get update brings the lists"
    (cd "$K" && quietly apt-get -o APT::Sandbox::User=root -o APT::Get::AllowUnauthenticated=false download "$P" && dpkg-deb -x ./*.deb . && rm -f ./*.deb) || fail "the kernel package $P"
    V=$(ls "$K"/usr/lib/modules 2>/dev/null || ls "$K"/lib/modules)
    [ -d "$K/lib/modules" ] || ln -s usr/lib "$K/lib"
    depmod -b "$K" "$V" || fail "depmod"
    echo "$V" >"$K/ok"
}
old_kernel() { # Linux 5.4 of Ubuntu 20.04, and a system with the oldest C library that FreeMix promises: AlmaLinux 9
    [ "$(id -u)" = 0 ] || fail "old-kernel needs root, to keep the owners of the files"
    fresh old-kernel; files old-kernel
    mkdir "$WORK/system"
    quietly python3 -B tools/e2e/pull_image.py docker.io/library/almalinux@sha256:02df05719ef287ebd0df0a1eedb9172a00bd70703aed7b25660e426b8e0d6047 "$WORK/system"
    tar -cpf "$WORK/system.tar" -C "$WORK/system" . && mv "$WORK/system.tar" "$FM_PEERS/old-kernel/system.tar"
}
root() { # SUITE SCRIPT: a Debian or Ubuntu of its own for the scripts that source forky_root.sh, with the packages that SCRIPT names
    need debootstrap; [ "$(id -u)" = 0 ] || fail "$PEER needs root"
    ROOT="$FM_PEERS/root-$1"; rm -rf --one-file-system "$ROOT"
    packages=$(sed -n 's/^install_desktop //p' "tools/e2e/$2"); [ -n "$packages" ] || fail "$2 names no packages"
    case $1 in
        noble) set -- noble http://archive.ubuntu.com/ubuntu --components=main,universe ;;
        *) set -- "$1" http://deb.debian.org/debian --components=main ;;
    esac
    # Without the archive's key, which ubuntu-keyring has for Ubuntu, this ends here.
    quietly debootstrap --force-check-gpg --variant=minbase --include=ca-certificates "$3" "$1" "$ROOT" "$2"
    # shellcheck disable=SC2086
    quietly chroot "$ROOT" env DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends $packages
    : >"$ROOT/ready"
}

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
        omt) files omt; FM_WORK="$WORK" sh tools/ci/peers_omt.sh 9<&- ;;
        root-forky) root forky portal_wlroots.sh ;;
        root-noble) root noble pipewire_old.sh ;;
        *) grep -q "^$PEER$TAB" tools/ci/peers.tsv || fail "there is no peer $PEER; without a name this lists them"; files "$PEER" ;;
    esac
    rm -rf "$WORK"/src "$WORK"/timecode "$WORK"/libltc "$WORK"/node "$WORK"/system
    echo "ok: $PEER"
done
