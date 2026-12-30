#!/bin/sh
# Compares the codecs the relay could use, in an optimised build: bytes, PSNR and time of a 1080p picture. First it
# times what a raw picture costs the show thread: NV12, whose colour is placed between the columns, and BGRA.
set -eu
: "${FM_WORK:?}"
blood build --release --db "$FM_WORK/db" freemix_relay_probe.main -o "$FM_WORK/relay-probe" >"$FM_WORK/build.log" 2>&1 \
    || { tail -n 40 "$FM_WORK/build.log"; echo "FAIL build"; exit 1; }
timeout 60 "$FM_WORK/relay-probe" bench raw || { echo "FAIL raw"; exit 1; }
timeout 300 "$FM_WORK/relay-probe" bench || { echo "FAIL bench"; exit 1; }
echo "PASS bench"
