#!/bin/sh
# Judges the programs of the Linux release that lie in FM_BIN: none may need a newer glibc than pkgs/install/release.blood
# promises. package_linux.sh refuses the same, but it needs every program and comes last, so CI runs this one as soon as
# anything is built. A development build will do; its packed relocations are no finding (build.sh makes the release without).
. tools/e2e/lib.sh
[ "$(uname -s)" = Linux ] || lacks "Linux"
need python3 awk
set --
missing=""
for name in $(awk -F'\t' '!/^#/ && $3 == "yes" {print $1}' tools/package/programs.tsv); do
    if [ -f "$FM_BIN/$name" ]; then set -- "$@" "$FM_BIN/$name"; else missing="$missing $name"; fi
done
[ $# -gt 0 ] || fail "$FM_BIN holds no program of the Linux release"
code=0
python3 -B tools/package/package.py glibc --dev "$@" >"$FM_WORK/said" 2>&1 || code=$?
cat "$FM_WORK/said"
[ "$code" = 0 ] || fail "$(sed -n 's/^package.py: //p' "$FM_WORK/said" | head -n 1)"
[ -z "$missing" ] || echo "NOT JUDGED, because they are not built here:$missing"
pass "$# programs need no newer glibc than the promised one"
