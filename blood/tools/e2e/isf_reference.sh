#!/bin/sh
# VJ-002. Shaders with several passes, with buffers that last and with pictures, drawn by freemix-fx-host and by the renderer
# of ISF's authors (the package interactive-shader-format, in WebGL in a headless Chromium), and compared place by place.
#
# What proves what:
# - Seven files of our own. Each has a picture that the words of the format fix, so a difference also says who is right.
# - A published set where FM_ISF_SET names a directory with one (isf_published.sh says how to get it): the files with more
#   than one pass, a buffer or a picture. Files with sound, with the date and transitions are not compared, and are named.
# - Both draw in software. It says nothing about a graphics card or a driver.
# Needs freemix-fx-host and freemix-fx-probe in $FM_BIN, chromium, and the renderer that tools/ci/peers.sh fetches.
set -eu
: "${FM_BIN:?needs the directory with freemix-fx-host and freemix-fx-probe}" "${FM_WORK:?needs a work directory}"
. tools/e2e/present.sh
command -v chromium >/dev/null || lacks_packages chromium
want_peer isf-js node_modules/interactive-shader-format/dist/build.js
python3 -B tools/e2e/chromium_start.py --place || exit 77
RENDERER="$FM_PEERS/isf-js/node_modules/interactive-shader-format/dist/build.js"
timeout -k 5 200 python3 -I -B tools/e2e/isf_reference.py own "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$RENDERER"
echo 'PASS ISF passes, buffers and pictures: 7 files of our own are the same in both renderers'
if [ -z "${FM_ISF_SET:-}" ]; then
    echo 'SKIPPED the published set: FM_ISF_SET names no directory. Nothing is said about those files.'
    exit 0
fi
timeout -k 5 1500 python3 -I -B tools/e2e/isf_reference.py set "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$RENDERER" "$FM_ISF_SET"
echo 'PASS the published ISF files with passes, buffers and pictures'
