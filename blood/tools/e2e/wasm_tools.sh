# Sourced by the wasm_*.sh scripts. Installs the exact compilers whose modules are in the tree, and compares
# with those modules. Whatever is missing is a failure: nothing here passes without having compared.
CLANG_19=19.1.7
CLANG_22=22.1
ASSEMBLYSCRIPT=0.28.21

wasm_fail() { echo "FAIL $1" >&2; exit 1; }

# wasm_packages NAME...: installs Debian packages that are not here yet.
wasm_packages() {
    missing=""
    for p in "$@"; do dpkg-query -W -f '${Status}' "$p" 2>/dev/null | grep -q 'ok installed' || missing="$missing $p"; done
    [ -n "$missing" ] || return 0
    [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null || wasm_fail "these packages are needed:$missing"
    # shellcheck disable=SC2086
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends $missing; } >"$FM_WORK/apt.log" 2>&1 ||
        { tail -n 5 "$FM_WORK/apt.log" >&2; wasm_fail "could not install:$missing"; }
}

# wasm_clang MAJOR VERSION: another version makes other modules, so it is refused.
# FM_WASM_LLVM names a folder with LLVM's own release of that version, for a system whose packages have another one.
wasm_clang() {
    if [ -x "${FM_WASM_LLVM:-}/bin/clang-$1" ]; then PATH="$FM_WASM_LLVM/bin:$PATH"; export PATH
    else wasm_packages "clang-$1" "lld-$1"; fi
    said="$("clang-$1" --version | head -n 1)"
    case "$said" in *" $2"*) echo "$said" ;; *) wasm_fail "clang $2 is needed, here is: $said" ;; esac
}

# wasm_same NAME MADE REFERENCE
wasm_same() {
    [ -s "$2" ] || wasm_fail "$1: the compiler gave no module"
    if ! cmp "$2" "$3" >&2; then
        echo "module $1 $(wc -c <"$2" | tr -d ' ')"; base64 -w 100 "$2"; echo end
        [ -s "$3" ] || wasm_fail "$1: the reference $3 is missing"
        wasm_fail "$1: the source no longer gives the module in the tree"
    fi
    echo "PASS $1: $(wc -c <"$2" | tr -d ' ') bytes, as in $4"
}

# wasm_constant FILE NAME OUT: the module that a Blood test holds in base64.
wasm_constant() {
    python3 - "$1" "$2" "$3" <<'PY'
import base64, re, sys
found = re.findall(r'priv const %s: str = "([A-Za-z0-9+/=]+)"' % re.escape(sys.argv[2]), open(sys.argv[1]).read())
if len(found) != 1: sys.exit("%s has %d constants named %s" % (sys.argv[1], len(found), sys.argv[2]))
open(sys.argv[3], "wb").write(base64.b64decode(found[0], validate=True))
PY
}

# wasm_modules NAME...: compiles tools/e2e/wasm/NAME.c into $modules.
wasm_modules() {
    modules="$FM_WORK/modules"
    mkdir -p "$modules"
    for name in "$@"; do
        clang-19 --target=wasm32 -O2 -std=c11 -nostdlib -ffreestanding -DTITLE=5 -Wno-pointer-to-int-cast -Wno-int-to-pointer-cast \
            -Wl,--no-entry -Wl,--strip-all -Wl,-z,stack-size=8192 -o "$modules/$name.wasm" "tools/e2e/wasm/$name.c" || fail "clang compiles $name.c"
    done
}
