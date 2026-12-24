#!/bin/sh
# Still pictures written by real encoders (libtiff, ImageMagick, libpng, libjpeg, libwebp), decoded here and compared
# with littleCMS. Three runs in a row by default, each with other pictures. Installs what it needs as root on Debian.
. tools/e2e/lib.sh
ready() { command -v tiffcp && { command -v magick || command -v convert; } && [ -d /usr/share/color/icc ] && /usr/bin/python3 -c 'import numpy, tifffile, PIL.ImageCms'; }
ready >/dev/null 2>&1 || {
    [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null 2>&1 || fail "this script needs tiffcp, ImageMagick, numpy, tifffile and Pillow"
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
        python3-pil python3-numpy python3-tifffile liblcms2-2 libtiff-tools imagemagick icc-profiles-free colord-data; } >"$FM_WORK/apt.log" 2>&1 \
        || fail "the encoders could not be installed: $(tail -1 "$FM_WORK/apt.log")"
}
tree="$FM_WORK/tree"
mkdir -p "$tree/apps" "$tree/pkgs"
cp -a package.lock workspace.blood .blood "$tree/"
for name in types color video; do cp -a "pkgs/$name" "$tree/pkgs/"; done
[ ! -d pkgs/_deps ] || cp -a pkgs/_deps "$tree/pkgs/"
cp -a tools/e2e/still_probe "$tree/apps/freemix-still-probe"
PROBE="$FM_WORK/freemix-still-probe"
(cd "$tree" && blood build --dev --db "$FM_BIN/../still-probe-db" freemix_still_probe.main -o "$PROBE") >"$FM_WORK/build.log" 2>&1 || {
    tail -40 "$FM_WORK/build.log" | cut -c1-500
    fail "freemix-still-probe did not build"
}
runs="${FM_STILL_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    work="$FM_WORK/run-$n"
    mkdir -p "$work"
    /usr/bin/python3 -B tools/e2e/still_files.py "$work" "$n" >"$work.files" 2>&1 || { tail -20 "$work.files"; fail "the files of run $n could not be made"; }
    code=0
    /usr/bin/python3 -B tools/e2e/still_judge.py "$PROBE" "$work" >"$work.out" 2>&1 || code=$?
    # The first run in full; later ones only when they fail.
    if [ "$n" = 1 ] || [ "$code" != 0 ]; then grep -v Warning "$work.files"; cat "$work.out"; else tail -1 "$work.out"; fi
    [ "$code" = 0 ] || fail "still pictures, run $n of $runs"
    pass "run $n of $runs: $(grep -c '' "$work/list") files"
    n=$((n + 1))
done
pass "still_reference"
