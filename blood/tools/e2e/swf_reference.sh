#!/bin/sh
# Makes Flash movies with swfc (swftools) and swfmill, two programs that share no code with FreeMix or each other, and
# compares the title that FreeMix makes of each with what the Flash player Ruffle draws in a headless Chromium. (swfrender of
# swftools is no judge: it paints fills over lines, ignores color transforms and misplaces gradients that are scaled.)
# Needs the built freemix-svg-probe, python3, chromium and a Debian amd64 root shell with FFmpeg: both makers are long gone from
# Debian, so their last packages come from archive.debian.org. They and Ruffle from npm are checked by digest.
. tools/e2e/lib.sh
need_x86 "swftools and swfmill come as Debian's last amd64 packages"
need_binary freemix-svg-probe
need python3 ffmpeg chromium curl dpkg-deb sha256sum
python3 -B tools/e2e/chromium_start.py --place || exit 77
dejavu=/usr/share/fonts/truetype/dejavu
{ apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends fonts-dejavu-core libgif7 libfreetype6 \
    libjpeg62-turbo libmp3lame0 libxslt1.1 libxml2 libpng16-16t64; } >"$FM_WORK/apt.log" 2>&1 || fail "libraries could not be installed: $(tail -1 "$FM_WORK/apt.log")"
old="$FM_WORK/old"
mkdir -p "$old/deb" "$FM_WORK/swf"
fetch() {
    curl -sfL -o "$old/deb/$2" "http://archive.debian.org/debian/pool/main/$1/$2" || fail "$2 could not be fetched"
    [ "$(sha256sum "$old/deb/$2" | cut -d' ' -f1)" = "$3" ] || fail "$2 has digest $(sha256sum "$old/deb/$2" | cut -d' ' -f1)"
    dpkg-deb -x "$old/deb/$2" "$old"
}
fetch s/swftools "swftools_0.9.2+git20130725-4.1_amd64.deb" a01e395facd5470b63d3fb435d151c5a5c43c4d7ee0c9add75ab03fc2545a015
fetch s/swfmill "swfmill_0.3.6-1+b1_amd64.deb" f42afba04e89158ed1a81e4234374bf4444abc8c40013cac20b8a25a571ca46e
fetch z/zziplib "libzzip-0-13_0.13.62-3.2~deb9u1_amd64.deb" 7451e79a7307bef3920c774c00a6da6eb6402b64aeff2226e69ab87dc1aa8613
LD_LIBRARY_PATH="$old/usr/lib:$old/usr/lib/x86_64-linux-gnu:$old/lib/x86_64-linux-gnu"
PATH="$old/usr/bin:$PATH"
export LD_LIBRARY_PATH PATH
for tool in swfc swfmill; do ldd "$old/usr/bin/$tool" | grep "not found" && fail "$tool lacks a library"; done
curl -sfL -o "$old/ruffle.tgz" https://registry.npmjs.org/@ruffle-rs/ruffle/-/ruffle-0.8.0.tgz || fail "Ruffle could not be fetched"
[ "$(sha256sum "$old/ruffle.tgz" | cut -d' ' -f1)" = 33e36db218a69723bf9263ccaddcabf2a8cf59d4634e28fa89a60d6969357363 ] || fail "Ruffle has another digest"
mkdir "$FM_WORK/ruffle"
tar -xzf "$old/ruffle.tgz" -C "$FM_WORK/ruffle" --strip-components=1
python3 -B tools/e2e/swf_judge.py "$FM_BIN/freemix-svg-probe" "$FM_WORK/swf" "$dejavu/DejaVuSans.ttf" "$FM_WORK/ruffle" || fail "the movies differ"
pass "swf_reference"
