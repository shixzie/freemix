#!/bin/sh
# Draws the drawings of pkgs/titles/svg_editor_tests.blood and svg_feature_tests.blood as titles and with librsvg, and
# compares pixels. Both sides may use one font family only, DejaVu Sans.
# Needs the built freemix-svg-probe, python3, rsvg-convert and the font, which it installs itself as root on Debian.
. tools/e2e/lib.sh
need_binary freemix-svg-probe
dejavu=/usr/share/fonts/truetype/dejavu
if ! command -v rsvg-convert >/dev/null 2>&1 || [ ! -f $dejavu/DejaVuSans-Bold.ttf ]; then
    [ "$(id -u)" = 0 ] && command -v apt-get >/dev/null 2>&1 || fail "this script needs rsvg-convert and DejaVu Sans"
    { apt-get update && DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends librsvg2-bin fonts-dejavu-core; } >"$FM_WORK/apt.log" 2>&1 \
        || fail "rsvg-convert could not be installed: $(tail -1 "$FM_WORK/apt.log")"
fi
need rsvg-convert python3
mkdir -p "$FM_WORK/fonts"
cp $dejavu/DejaVuSans.ttf $dejavu/DejaVuSans-Bold.ttf "$FM_WORK/fonts/"
cat >"$FM_WORK/fonts.conf" <<EOF
<?xml version="1.0"?><!DOCTYPE fontconfig SYSTEM "fonts.dtd"><fontconfig><dir>$FM_WORK/fonts</dir><cachedir>$FM_WORK/fontcache</cachedir></fontconfig>
EOF
FONTCONFIG_FILE="$FM_WORK/fonts.conf"
export FONTCONFIG_FILE
rsvg-convert --version
python3 tools/e2e/svg_judge.py "$FM_BIN/freemix-svg-probe" "$FM_WORK" "$FM_WORK/fonts" \
    pkgs/titles/svg_editor_tests.blood pkgs/titles/svg_feature_tests.blood || fail "the drawings differ"
pass "svg_reference"
