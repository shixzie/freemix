#!/bin/sh
# OR-016. How a direct VMX camera's recording follows its sender's clock on a real daemon. About four minutes.
#   stall   four 50 fps senders on the show's own clock for 60 s. The daemon stands still for 100 ms in the first
#           second. No picture is in the recording twice or left out by a slip, and all keep their sender's spacing.
#           The OMT intake holds three pictures, so a stall can cost some: their places are empty, and never more
#           than the daemon says that it dropped. The limit is 6 a camera: the 5 that arrive in 100 ms and one that
#           waited.
#   drift   one sender 1.6 % fast and one 1.6 % slow for 150 s, which takes them 2.4 s from the show: nothing is
#           refused, and single pictures are left out or stored twice without a hole. None may be dropped.
# With more dropped than that, by a machine with other work, it prints what it saw and ends with "NO VERDICT" and exit 75.
# Exit 75 is never evidence: this row is not proven by it. A second 75 in a quiet slot is a failure to look into, not a
# busy machine: a daemon that always drops and counts would end so every time.
# The daemon has one number for the pictures and the sounds that it dropped. A lost picture is in it with its sound, so
# half of that number, rounded up, is what may be missing. What misses beyond that, also at the start or the end, and
# pictures out of order are failures on every machine.
# Only 25 and 50 fps are supported, the rates of the two cases. At 30 or 60 every picture would fail on its duration.
# One run of stall proves little either way. A daemon that dates pictures by an overdue tick shows it ("has no picture
# twice and none left out", with "twice" above 0) only if one arrives between its two reads while it catches up: by a
# model, in 20 to 100 % of the runs, and on a busy machine such a run can end as 75, so it needs a quiet one. What
# proves that rule is the test "omt arrival: a tick that is overdue does not date the pictures it reads before they
# arrived" in apps/freemixd.
# VMX_CASES="stall" runs one. VMX_STALL_MS=100 is the length of the stall.
# Each run first shows the judge made-up recordings with and without faults. --self-test does only that.
. tools/e2e/lib.sh
need python3
python3 -B -u tools/e2e/replay_vmx_long.py --self-test || fail "replay_vmx_long: the judge itself is wrong, see above"
[ "${1-}" != --self-test ] || exit 0
need ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
code=0
python3 -B -u tools/e2e/replay_vmx_long.py ${VMX_CASES-stall drift} || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "replay_vmx_long: see above"
pass "replay_vmx_long"
