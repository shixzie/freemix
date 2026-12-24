#!/bin/sh
# The Linux MIDI ports against a pseudo-terminal in place of a device. See surface_cable.py.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
P="$FM_BIN/freemix-surface-probe"
echo "devices of this kernel: $("$P" list | tr '\n' ' ')"
for round in 1 2 3; do
    mkdir "$FM_WORK/$round"
    timeout 60 python3 -I tools/e2e/surface_cable.py "$P" "$FM_WORK/$round"
    echo "PASS round $round"
done
