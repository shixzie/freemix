#!/bin/sh
# Makes a release from the executables in FM_BIN: a folder, a .tar.xz and a .deb. Makes it
# twice, at two places, and compares the bytes. install_smoke.sh installs what this leaves.
. tools/e2e/lib.sh
if ! command -v man >/dev/null && [ "$(id -u)" = 0 ]; then
    apt-get update -qq >/dev/null 2>&1 || true
    apt-get install -y -qq man-db >/dev/null 2>&1 || fail "cannot install man-db"
fi
need python3 dpkg-deb sha256sum man systemd-analyze bash
P=tools/package
python3 -B $P/package.py mac
pass "the data for the macOS app fits together (nothing was built, signed or installed for macOS)"

OUT="${FM_RELEASE:-$FM_BIN/../release}"
rm -rf "$OUT"
mkdir -p "$OUT" "$FM_WORK/other/place"
for at in "$OUT" "$FM_WORK/other/place"; do
    python3 -B $P/package.py layout "$FM_BIN" "$at/tree" /opt/freemix
    python3 -B $P/package.py layout "$FM_BIN" "$at/usr" /usr >/dev/null
    python3 -B $P/package.py tar "$at/tree" "$at/freemix-linux.tar.xz" freemix
    TZ=Asia/Tokyo python3 -B $P/package.py deb "$at/usr" "$at/freemix.deb"
    # Nothing of the hour or the order of the disk may stay in it.
    sleep 1.1
done
for name in freemix-linux.tar.xz freemix.deb; do
    cmp "$OUT/$name" "$FM_WORK/other/place/$name" || fail "$name differs when it is made twice"
done
pass "the archive and the package are the same bytes when made twice"

tail -n +2 "$OUT/tree/share/freemix/manifest.tsv" | awk -F'\t' '{print $1 "  " $4}' >"$FM_WORK/sums"
(cd "$OUT/tree" && sha256sum --quiet -c "$FM_WORK/sums") || fail "the manifest"
[ "$(find "$OUT/tree" -type f | wc -l)" = "$(($(wc -l <"$FM_WORK/sums") + 1))" ] || fail "a file is not in the manifest"
[ -z "$(find "$OUT/tree" ! -type f ! -type d)" ] || fail "something other than files and folders"
[ -z "$(find "$OUT/tree" -perm /022)" ] || fail "others may write a file"
if grep -rl -e "$FM_WORK" "$OUT/usr" "$OUT/tree" | grep .; then fail "a path of this machine is in a file"; fi
pass "the manifest has every file with its SHA-256"

for page in man1/freemix-cli.1 es/man1/freemix-cli.1 ar/man1/freemix-cli.1 man1/freemixd.1; do
    LC_ALL=C.UTF-8 MANWIDTH=100 man --warnings -l "$OUT/tree/share/man/$page" >"$FM_WORK/page" 2>"$FM_WORK/warn" || fail "man $page"
    grep -v "can't break line\|cannot break line\|cannot adjust line" "$FM_WORK/warn" >"$FM_WORK/warn2" || true
    [ ! -s "$FM_WORK/warn2" ] || { head -5 "$FM_WORK/warn2"; fail "man complains about $page"; }
    [ "$(wc -l <"$FM_WORK/page")" -gt 60 ] || fail "$page is nearly empty"
done
grep -q -- '--control-listen' "$FM_WORK/page" || fail "the page of freemixd"
pass "man shows all four pages without a complaint"

mkdir -p "$FM_WORK/units"
cp "$OUT/usr/lib/systemd/system/freemix.service" "$FM_WORK/units/freemix.service"
sed -i "s|/usr/lib/freemix/start|/bin/true|" "$FM_WORK/units/freemix.service"
systemd-analyze verify --man=no "$FM_WORK/units/freemix.service" >"$FM_WORK/verify" 2>&1 || { cat "$FM_WORK/verify"; fail "systemd refuses the unit"; }
[ ! -s "$FM_WORK/verify" ] || { cat "$FM_WORK/verify"; fail "systemd complains about the unit"; }
systemd-analyze security --offline=true "$FM_WORK/units/freemix.service" 2>/dev/null | tail -1
pass "systemd takes the unit"
dpkg-deb --info "$OUT/freemix.deb" | sed -n '/Package:/,/Suggests:/p'
awk -F'\t' '$4 ~ /^bin\// {printf "  %10d %s\n", $2, $4}' "$OUT/tree/share/freemix/manifest.tsv"
(cd "$OUT" && sha256sum freemix-linux.tar.xz freemix.deb && ls -l freemix-linux.tar.xz freemix.deb | awk '{print $5, $9}')
echo "PASS package_linux"
