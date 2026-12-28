#!/bin/sh
# Makes Flash movies with swfc (swftools) and swfmill, two programs that share no code with FreeMix or each other, and
# compares the title that FreeMix makes of each with what the Flash player Ruffle draws in a headless Chromium. (swfrender of
# swftools is no judge: it paints fills over lines, ignores color transforms and misplaces gradients that are scaled.)
# Needs the built freemix-svg-probe, python3, chromium and a Debian amd64 system with FFmpeg: both makers are long gone from
# Debian, so their last packages come from archive.debian.org. tools/ci/peers.sh fetched them and Ruffle.
. tools/e2e/lib.sh
need_x86 "swftools and swfmill come as Debian's last amd64 packages"
need_binary freemix-svg-probe
need python3 ffmpeg chromium dpkg-deb
python3 -B tools/e2e/chromium_start.py --place || exit 77
dejavu=/usr/share/fonts/truetype/dejavu
want_packages fonts-dejavu-core libgif7 libfreetype6 libjpeg62-turbo libmp3lame0 libxslt1.1 libxml2 libpng16-16t64
old="$FM_WORK/old"
mkdir -p "$old" "$FM_WORK/swf" "$FM_WORK/ruffle"
for one in swftools swfmill libzzip; do peer_file swf $one.deb; dpkg-deb -x "$PEER_FILE" "$old"; done
LD_LIBRARY_PATH="$old/usr/lib:$old/usr/lib/x86_64-linux-gnu:$old/lib/x86_64-linux-gnu"
PATH="$old/usr/bin:$PATH"
export LD_LIBRARY_PATH PATH
for tool in swfc swfmill; do ldd "$old/usr/bin/$tool" | grep "not found" && fail "$tool lacks a library"; done
peer_file swf ruffle.tgz
tar -xzf "$PEER_FILE" -C "$FM_WORK/ruffle" --strip-components=1
python3 -B tools/e2e/swf_judge.py "$FM_BIN/freemix-svg-probe" "$FM_WORK/swf" "$dejavu/DejaVuSans.ttf" "$FM_WORK/ruffle" || fail "the movies differ"
pass "swf_reference"
