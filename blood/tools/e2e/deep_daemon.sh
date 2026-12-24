#!/bin/sh
# The linear (10-bit) picture path of a real daemon at full rate: two 10-bit clips, one graded,
# in a virtual set under a title, recorded in 10 bits, with a MultiView drawn on every tick.
# Fails when a tick is skipped or a recorded picture repeats the one before. Wants an idle machine;
# 1920x1080@60 has no room to spare on 32 CPUs, and 3840x2160@30 does not keep up there.
#   DEEP_CASES="1920x1080@30 ..."   DEEP_SECONDS=60   DEEP_CPUS="32 16"
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe taskset
need_binary freemixd
need_binary freemix-cli
python3 -I tools/e2e/deep_daemon.py "$FM_BIN/freemixd" "$FM_WORK" "${DEEP_SECONDS:-60}" "${DEEP_CPUS:-all}" \
    ${DEEP_CASES:-1920x1080@30} || fail "the 10-bit show at full rate"
pass "the 10-bit show at full rate"
