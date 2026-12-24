#!/bin/sh
# A crash of Studio and what follows, with real processes, files and sockets:
# freemix-rejoin-probe is Studio's own launch, rejoin and supervision without a window.
#   studio_rejoin.sh     three runs; FM_REJOIN_RUNS changes that
# Needs freemixd, freemix-rejoin-probe and freemix-cli in $FM_BIN, python3, ffmpeg and ffprobe. Linux only.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
umask 077
for tool in python3 ffmpeg ffprobe; do command -v "$tool" >/dev/null || { echo "FAIL $tool is missing"; exit 1; }; done
for name in freemixd freemix-rejoin-probe freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
runs="${FM_REJOIN_RUNS:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir "$FM_WORK/$n"
    echo "== run $n"
    FM_WORK="$FM_WORK/$n" timeout 280 python3 -B tools/e2e/studio_rejoin.py || { echo "FAIL studio_rejoin run $n"; exit 1; }
    n=$((n + 1))
done
echo "PASS studio_rejoin: $runs runs in a row"
