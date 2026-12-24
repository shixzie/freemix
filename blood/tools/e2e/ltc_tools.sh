#!/bin/sh
# Builds ltcgen and ltcdump into /root/ltc-tools/bin for ltc_files.sh and ltc_daemon.sh: evidence only, never shipped.
# ltc-tools 0.7.0 (GPL-2) on libltc 1.3.2 (LGPL-3), both by Robin Gareus; Debian no longer has ltc-tools.
. tools/e2e/lib.sh
if ! command -v cc >/dev/null || ! command -v git >/dev/null; then { apt-get update -q && apt-get install -y -q gcc libc6-dev git; } >/dev/null 2>&1 || true; fi
need cc git
D=/root/ltc-tools
if [ ! -d "$D/src/.git" ]; then rm -rf "$D/src"; git clone -q --depth 1 --branch v0.7.0 https://github.com/x42/ltc-tools "$D/src" || fail "ltc-tools sources"; fi
if [ ! -d "$D/libltc/.git" ]; then rm -rf "$D/libltc"; git clone -q --depth 1 --branch v1.3.2 https://github.com/x42/libltc "$D/libltc" || fail "libltc sources"; fi
[ -f /usr/include/sndfile.h ] || { apt-get update -q && apt-get install -y -q libsndfile1-dev; } >/dev/null 2>&1 || fail "libsndfile"
mkdir -p "$D/bin"; cd "$D"
L="libltc/src/ltc.c libltc/src/decoder.c libltc/src/encoder.c libltc/src/timecode.c"
C="src/ltcframeutil.c src/timecode.c"
for tool in ltcgen ltcdump; do
    # shellcheck disable=SC2086
    cc -O2 -w -DVERSION='"0.7.0"' -Ilibltc/src -Isrc -o bin/$tool src/$tool.c src/common_$tool.c $C $L -lsndfile -lm 2>"$FM_WORK/$tool.log" \
        || { tail -20 "$FM_WORK/$tool.log"; ls src; fail "$tool does not build"; }
done
(cd src && git describe --tags --always); (cd libltc && git describe --tags --always)
bin/ltcgen -f 25/1 -t 01:00:00:00 -l 00:00:01:00 "$FM_WORK/a.wav" >/dev/null 2>&1
[ "$(bin/ltcdump "$FM_WORK/a.wav" | grep -c '|  *[0-9]')" -ge 25 ] || fail "ltcdump does not read ltcgen"
echo "PASS ltc_tools"
