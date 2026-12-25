#!/bin/sh
# "One more 1080p60 encode?", asked of a real daemon while it encodes one, and then answered by adding it.
# Linux only. The cases differ in how many busy programs share the machine.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd
need_binary freemix-cli
python3 -I tools/e2e/capacity_daemon.py "$FM_BIN" "$FM_WORK" || fail "the answer about one more encode"
pass "the answer about one more encode"
