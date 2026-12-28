#!/bin/sh
# OR-016. How a direct VMX camera's recording follows its sender's clock on a real daemon. About four minutes.
#   stall   four 50 fps senders on the show's own clock for 60 s. The daemon stands still for 100 ms in the first
#           second. No picture is in the recording twice or left out by a slip, and all keep their sender's spacing.
#           The OMT intake holds three pictures, so a stall can cost some: their places are empty, and never more
#           than the daemon says that it dropped.
#   drift   one sender 1.6 % fast and one 1.6 % slow for 150 s, which takes them 2.4 s from the show: nothing is
#           refused, and single pictures are left out or stored twice without a hole.
# VMX_CASES="stall" runs one. VMX_STALL_MS=100 is the length of the stall.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/replay_vmx_long.py ${VMX_CASES:-stall drift} || fail "replay_vmx_long: see above"
pass "replay_vmx_long"
