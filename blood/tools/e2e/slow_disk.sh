#!/bin/sh
# What a disk that hesitates does to the show, with a real daemon. See slow_disk.py.
#   SLOW_CASES="healthy:10:1 sync:10:1"   SLOW_SECONDS=20   SLOW_BIN=another freemixd
. tools/e2e/lib.sh
need python3 cc ffmpeg
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
echo "machine: $(nproc) cpus, $(sed -n 's/^model name.*: //p' /proc/cpuinfo | head -1), work on $(df --output=fstype "$FM_WORK" | tail -1), load $(cut -d' ' -f1-3 /proc/loadavg)"
python3 tools/e2e/slow_disk.py "${SLOW_BIN:-$FM_BIN/freemixd}" "$FM_WORK/slow_disk.so" "$FM_WORK" "${SLOW_SECONDS:-20}" \
    ${SLOW_CASES:-healthy:0:0 healthy:10:1 healthy:100:1 sync:10:1 all:10:1} || fail "slow_disk"
