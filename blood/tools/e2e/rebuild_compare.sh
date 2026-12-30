#!/bin/sh
# Builds a release again from this source and compares every byte with the one in FM_RELEASE
# (or beside FM_BIN), which package_linux.sh made. It builds in another folder, with an empty
# cache, another home, time zone, language and number of jobs: none of these may be in a program.
# FM_ONLY="NAME NAME" limits it to those programs, and then the packages are not compared.
# Needs blood and clang.
# With FM_NETWORK=1 it fetches the toolchain packages that package.lock names, from where that says, into a cache of its own. Without it, nothing.
. tools/e2e/lib.sh
need_x86 "tools/package/build.sh builds for x86-64-v3 only"
need blood clang ld.lld python3 sha256sum tar xz
OUT="${FM_RELEASE:-$FM_BIN/../release}"
for name in SHA256SUMS freemix-linux.tar.xz freemix.deb freemix.rpm freemix.spdx.json; do [ -s "$OUT/$name" ] || fail "$OUT/$name is missing: run package_linux.sh first, or unpack a release there"; done
(cd "$OUT" && sha256sum --quiet -c SHA256SUMS) || fail "the release differs from its own SHA256SUMS"
mkdir -p "$FM_WORK/release" "$FM_WORK/elsewhere/with a space" "$FM_WORK/home" "$FM_WORK/bin"
tar -xJf "$OUT/freemix-linux.tar.xz" -C "$FM_WORK/release"
MANIFEST="$FM_WORK/release/freemix/share/freemix/manifest.tsv"
[ -s "$MANIFEST" ] || fail "the archive has no manifest"
SOURCE="$FM_WORK/elsewhere/with a space/blood"
mkdir "$SOURCE"
tar --exclude=./.blood --exclude=./dist -cf - . | tar -xf - -C "$SOURCE"
JOBS="${FM_OTHER_JOBS:-3}"
# A flag in the environment must not get in either.
again() { (cd "$SOURCE" && env HOME="$FM_WORK/home" XDG_CACHE_HOME="$FM_WORK/home/cache" TZ=Pacific/Kiritimati LC_ALL=C BLOOD_JOBS="$JOBS" LDFLAGS=-Wl,-z,pack-relative-relocs BLOOD_CPU=x86-64-v2 PATH="$(dirname "$(readlink -f "$(command -v blood)")"):$PATH" "$@"); }
asks_network "the toolchain packages of package.lock, into an empty cache"
again blood pkg fetch >"$FM_WORK/fetch" 2>&1 || { tail "$FM_WORK/fetch"; fail "the toolchain packages cannot be fetched"; }
[ -d "$FM_WORK/home/cache" ] || fail "the build does not use the empty cache"
echo "compiler: $(blood --version | head -1); $(clang --version | head -1); $JOBS jobs"
python3 - "$OUT/freemix.spdx.json" "$(blood --version | head -1)" "$(clang --version | head -1)" "$(ld.lld --version | head -1)" <<'P' || fail "the release was built with other tools than this machine has, so its bytes may differ"
import json, sys
d = json.load(open(sys.argv[1]))
said = {p["name"]: p.get("versionInfo", "") + p.get("comment", "") for p in d["packages"]}
for name, mine in zip(("blood", "clang", "lld"), sys.argv[2:]):
    if mine not in said[name]: sys.exit("%s: here %r, for the release %r" % (name, mine, said[name]))
P

awk -F'\t' '!/^#/ && $3 == "yes" {print $1}' tools/package/programs.tsv >"$FM_WORK/programs"
[ -s "$FM_WORK/programs" ] || fail "no programs in programs.tsv"
seen=0
while read -r name; do
    if [ -n "${FM_ONLY:-}" ]; then case " $FM_ONLY " in *" $name "*) ;; *) continue ;; esac; fi
    want=$(awk -F'\t' -v p="bin/$name" '$4 == p {print $1}' "$MANIFEST")
    [ -n "$want" ] || fail "the release has no $name"
    again env FM_DB="$FM_WORK/db" sh tools/package/build.sh "$FM_WORK/bin" "$name" </dev/null >"$FM_WORK/build" 2>&1 || { tail -20 "$FM_WORK/build"; fail "building $name"; }
    have=$(sha256sum <"$FM_WORK/bin/$name" | cut -d' ' -f1)
    if [ "$have" != "$want" ]; then
        cmp "$FM_WORK/bin/$name" "$FM_WORK/release/freemix/bin/$name" || true
        fail "$name differs from the release: $have, not $want"
    fi
    pass "$name: the same $(wc -c <"$FM_WORK/bin/$name") bytes, $have"
    seen=$((seen + 1))
done <"$FM_WORK/programs"
[ "$seen" -gt 0 ] || fail "nothing was compared"
if [ -n "${FM_ONLY:-}" ]; then
    [ "$seen" = "$(echo "$FM_ONLY" | wc -w)" ] || fail "FM_ONLY names a program that is not in the release"
    echo "PASS rebuild_compare: only $FM_ONLY"
    exit 0
fi
FM_BIN="$FM_WORK/bin" FM_RELEASE="$FM_WORK/again" FM_WORK="$FM_WORK/pack" sh -c 'mkdir "$FM_WORK" && exec sh tools/e2e/package_linux.sh' >"$FM_WORK/packing" 2>&1 || { tail "$FM_WORK/packing"; fail "packing again"; }
cmp "$OUT/SHA256SUMS" "$FM_WORK/again/SHA256SUMS" || { diff "$OUT/SHA256SUMS" "$FM_WORK/again/SHA256SUMS"; fail "a package differs"; }
pass "the archive, both packages and the bill of materials are the same bytes too"
echo "PASS rebuild_compare: $seen programs"
