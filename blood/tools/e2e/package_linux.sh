#!/bin/sh
# Makes a release from the executables in FM_BIN: a folder, a .tar.xz, a .deb and a .rpm. Makes it
# twice, at two places, and compares the bytes. install_smoke.sh installs what this leaves.
. tools/e2e/lib.sh
# Others read what this makes.
umask 022
if ! command -v man >/dev/null && [ "$(id -u)" = 0 ]; then
    apt-get update -qq >/dev/null 2>&1 || true
    apt-get install -y -qq man-db >/dev/null 2>&1 || fail "cannot install man-db"
fi
if ! command -v rpmbuild >/dev/null && [ "$(id -u)" = 0 ]; then
    apt-get update -qq >/dev/null 2>&1 || true
    apt-get install -y -qq rpm >/dev/null 2>&1 || fail "cannot install rpm"
fi
need python3 rpmbuild rpm dpkg-deb sha256sum man systemd-analyze bash
P=tools/package
python3 -B $P/package.py mac
pass "the data for the macOS app fits together (nothing was built, signed or installed for macOS)"
# Stand-ins, for the places of the files and the refusals only.
MAC="$FM_WORK/FreeMix Studio.app"
mkdir -p "$MAC/Contents/MacOS" "$FM_WORK/macbin"
awk -F'\t' '!/^#/ && $4 == "yes" {print $1}' $P/programs.tsv | while read -r name; do echo "$name" >"$FM_WORK/macbin/$name"; done
cp "$FM_WORK/macbin/freemix-studio" "$FM_WORK/macbin/freemixd" "$MAC/Contents/MacOS/"
echo plist >"$MAC/Contents/Info.plist"
python3 -B $P/package.py app "$FM_WORK/macbin" "$MAC"
worker="$MAC/Contents/MacOS/freemix-av-worker"
[ -x "$worker" ] && cmp "$FM_WORK/macbin/freemix-av-worker" "$worker" || fail "the AV worker is missing or changed"
python3 -B $P/package.py rights | grep -Fx "$(printf 'freemix-av-worker\t-')" >/dev/null || fail "the AV worker must be signed without extra entitlements"
(cd "$MAC" && find . -type f | sed 's|^\./||' | sort) >"$FM_WORK/macfiles"
grep -v '^#' $P/macos/layout.tsv | cut -f1 | sort | cmp - "$FM_WORK/macfiles" || fail "the app holds other files than macos/layout.tsv"
if grep -q '@[A-Z]*@' "$MAC/Contents/Resources/start"; then fail "the start script of the app has an empty place"; fi
if python3 -B $P/package.py app "$FM_WORK/macbin" "$MAC" 2>/dev/null; then fail "an app is filled twice"; fi
refuses() {
    if env "$@" sh $P/macos/sign.sh "$MAC" >"$FM_WORK/refusal" 2>&1; then fail "sign.sh goes on: $*"; fi
    grep -q 'Nothing was signed' "$FM_WORK/refusal" || { cat "$FM_WORK/refusal"; fail "sign.sh does not say why"; }
}
refuses A=1
refuses FREEMIX_SIGN_IDENTITY=-
refuses "FREEMIX_SIGN_IDENTITY=Apple Development: X"
refuses "FREEMIX_SIGN_IDENTITY=Developer ID Application: X"
refuses "FREEMIX_SIGN_IDENTITY=Developer ID Application: X" FREEMIX_NOTARY_PROFILE=x
rm -rf "$MAC"
pass "the app is filled as macos/layout.tsv says, and sign.sh refuses without a certificate, in words"

OUT="${FM_RELEASE:-$FM_BIN/../release}"
rm -rf "$OUT"
mkdir -p "$OUT" "$FM_WORK/other/place"
for at in "$OUT" "$FM_WORK/other/place"; do
    python3 -B $P/package.py layout "$FM_BIN" "$at/tree" /opt/freemix
    python3 -B $P/package.py layout "$FM_BIN" "$at/usr" /usr >/dev/null
    python3 -B $P/package.py tar "$at/tree" "$at/freemix-linux.tar.xz" freemix
    TZ=Asia/Tokyo python3 -B $P/package.py deb "$at/usr" "$at/freemix.deb"
    TZ=Asia/Tokyo python3 -B $P/package.py rpm "$at/usr" "$at/freemix.rpm"
    cp "$at/tree/share/doc/freemix/freemix.spdx.json" "$at/"
    python3 -B $P/package.py sums "$at"
    # Nothing of the hour or the order of the disk may stay in it.
    sleep 1.1
done
for name in freemix-linux.tar.xz freemix.deb freemix.rpm freemix.spdx.json SHA256SUMS; do
    cmp "$OUT/$name" "$FM_WORK/other/place/$name" || fail "$name differs when it is made twice"
done
(cd "$OUT" && sha256sum --quiet -c SHA256SUMS) || fail "SHA256SUMS"
pass "the archive, both packages and the bill of materials are the same bytes when made twice"

python3 - "$OUT" package.lock <<'P' || fail "the bill of materials"
import hashlib, json, os, re, sys
out, lock = sys.argv[1:]
d = json.load(open(out + "/freemix.spdx.json"))
ids = [p["SPDXID"] for p in d["packages"] + d["files"]]
assert len(ids) == len(set(ids)) and all(re.fullmatch(r"SPDXRef-[A-Za-z0-9.-]+", i) for i in ids)
known = set(ids) | {"SPDXRef-DOCUMENT"}
assert all(r["spdxElementId"] in known and r["relatedSpdxElement"] in known for r in d["relationships"])
wanted = set(re.findall(r'^      name: "([^"]+)"', open(lock).read(), re.M))
have = {p["name"]: p for p in d["packages"]}
assert wanted and wanted <= set(have), sorted(wanted - set(have))
for name in wanted:
    assert re.fullmatch(r"[0-9a-f]{64}", have[name]["checksums"][0]["checksumValue"]) and re.search(r"@[0-9a-f]{40}#", have[name]["downloadLocation"]) and have[name]["licenseDeclared"] == "MIT"
programs = {f["fileName"][6:]: f["checksums"][1]["checksumValue"] for f in d["files"]}
real = {n: hashlib.sha256(open(out + "/tree/bin/" + n, "rb").read()).hexdigest() for n in os.listdir(out + "/tree/bin")}
assert programs == real, "another program"
print("bill of materials: %d packages, %d programs" % (len(have), len(real)))
P
pass "the bill of materials names every package of package.lock and the bytes of every program"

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
rpm -K --nosignature "$OUT/freemix.rpm" >/dev/null || fail "rpm finds the package damaged"
mkdir "$FM_WORK/unrpm"
if ! command -v cpio >/dev/null; then apt-get install -y -qq cpio >/dev/null 2>&1 || fail "cannot install cpio"; fi
(cd "$FM_WORK/unrpm" && rpm2cpio "$OUT/freemix.rpm" | cpio -idm --quiet) || fail "the rpm cannot be opened"
grep -v '^#' "$FM_WORK/unrpm/usr/share/freemix/manifest.tsv" | awk -F'\t' '{print $1 "  " $4}' >"$FM_WORK/rpmsums"
[ -s "$FM_WORK/rpmsums" ] && (cd "$FM_WORK/unrpm/usr" && sha256sum --quiet -c "$FM_WORK/rpmsums") || fail "the list of files in the rpm is not that of its files"
pass "the list of files in the rpm fits the files in it"
rpm -qp --requires "$OUT/freemix.rpm" | grep -q 'libc.so.6(GLIBC_' || fail "the rpm does not name its C library"
dpkg-deb --info "$OUT/freemix.deb" | sed -n '/Package:/,/Suggests:/p'
awk -F'\t' '$4 ~ /^bin\// {printf "  %10d %s\n", $2, $4}' "$OUT/tree/share/freemix/manifest.tsv"
(cd "$OUT" && cat SHA256SUMS && ls -l freemix-linux.tar.xz freemix.deb freemix.rpm | awk '{print $5, $9}')
echo "PASS package_linux"
