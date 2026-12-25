#!/bin/sh
# Recordings on a disk that stalls, refuses or fills up, with a real daemon. The show and the other outputs must not notice.
#   DISK_CASES="start gap rhythm unfinished full"
. tools/e2e/lib.sh
need python3 cc ffmpeg ffprobe
need_binary freemixd
[ "$(id -u)" = 0 ] || fail "this script mounts small disks and needs root"
need_binary freemix-cli
cc -O2 -shared -fPIC -o "$FM_WORK/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
python3 tools/e2e/record_disk.py ${DISK_CASES:-start gap rhythm unfinished full} || fail "record_disk"
pass "record_disk"
