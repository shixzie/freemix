#!/bin/sh
# The linear (10-bit) picture path of a real daemon at full rate: two 10-bit clips, one graded,
# in a virtual set under a title, recorded in 10 bits, with a MultiView drawn on every tick.
# Fails when a tick is skipped or a picture of the Program recording repeats the one before; the
# MultiView may repeat only while the daemon says that it gives way. Wants an idle machine;
# on 32 CPUs of a Xeon 1920x1080@60 holds with fewer MultiView pictures and 3840x2160@30 does not
# hold; 1920x1080@30 holds on 16 as it is and on 8 with fewer MultiView pictures.
#   DEEP_PERF=file      profiles the threads with perf(1)
#   DEEP_CASES="1920x1080@30 ..."   DEEP_SECONDS=60   DEEP_CPUS="32 16"
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe taskset
need_binary freemixd
need_binary freemix-cli
python3 -I tools/e2e/deep_daemon.py "$FM_BIN/freemixd" "$FM_WORK" "${DEEP_SECONDS:-60}" "${DEEP_CPUS:-all}" \
    ${DEEP_CASES:-1920x1080@30} || fail "the 10-bit show at full rate"
pass "the 10-bit show at full rate"
