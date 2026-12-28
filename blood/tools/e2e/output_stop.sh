#!/bin/sh
# Three streams to local playlists and the recording of Program are stopped at one time, and one encoder ignores every
# signal and keeps its pipes, as on a dead disk. In real time: the others end at once and not with it, it is gone after its
# drain (15 s) and one second more, the show loses no tick by it, and no process is left.
# The rule itself is tested with a clock of its own in pkgs/live_sink/stop_order_tests.blood. A quiet machine, not root.
#   STOP_OTHERS_S=3.9  STOP_HUNG_S=19
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/output_stop.py "$FM_WORK/run" || fail "one encoder that hangs does not hold up the stop of the others"
pass "one encoder that hangs does not hold up the stop of the others"
