#!/bin/sh
# VJ-002. Shaders with several passes, with buffers that last and with pictures, drawn by freemix-fx-host and by the renderer
# of ISF's authors (the package interactive-shader-format, in WebGL in a headless Chromium), and compared place by place.
#
# What proves what:
# - Nine files of our own, one with every kind of control and one for the clock. Each has a picture that the words of the
#   format fix, so a difference also says who is right.
# - A published set where FM_ISF_SET names a directory with one (isf_published.sh says how to get it): the files with more
#   than one pass, a buffer or a picture. Files with sound, with the date and transitions are not compared, and are named.
# - Transitions, VJ-002.h4 still: not at all. freemix-fx-probe draws only their beginning.
# - Both draw in software. It says nothing about a graphics card or a driver.
#
# The renderer and a published set are code of others. They run inside Chromium's own sandbox or not at all: where it does not
# start with it, or where a process of it is outside, the script says why and ends with 77. Flags leave the browser no way to
# the network, and that is tried first, as a second belt. No sudo, and the profile is removed.
# Needs freemix-fx-host and freemix-fx-probe in $FM_BIN, chromium, and the renderer that tools/ci/peers.sh fetches.
set -eu
: "${FM_BIN:?needs the directory with freemix-fx-host and freemix-fx-probe}" "${FM_WORK:?needs a work directory}"
. tools/e2e/present.sh
command -v chromium >/dev/null || lacks_packages chromium
want_peer isf-js build.js
python3 -B tools/e2e/chromium_start.py --place || exit 77
RENDERER="$FM_PEERS/isf-js/build.js"
timeout -k 5 300 python3 -I -B tools/e2e/isf_reference.py own "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$RENDERER"
echo 'PASS ISF passes, buffers and pictures: 9 files of our own are the same in both renderers'
if [ -z "${FM_ISF_SET:-}" ]; then
    echo 'SKIPPED the published set: FM_ISF_SET names no directory. Nothing is said about those files.'
    exit 0
fi
timeout -k 5 1500 python3 -I -B tools/e2e/isf_reference.py set "$FM_BIN/freemix-fx-host" "$FM_BIN/freemix-fx-probe" "$RENDERER" "$FM_ISF_SET"
echo 'PASS the published ISF files with passes, buffers and pictures'
