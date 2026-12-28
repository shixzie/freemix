#!/bin/sh
# Direct VMX replay with no external sender, reference library or device.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/replay_vmx.py || fail "replay_vmx: see above"
pass "replay_vmx"
