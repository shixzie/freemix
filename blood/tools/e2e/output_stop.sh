#!/bin/sh
# Three streams to local playlists and the recording of Program are stopped at one time, and one encoder ignores every
# signal and keeps its pipes, as on a dead disk. In real time: the others end at once and not with it, it is gone after its
# drain (15 s) and one second more, the show loses no tick by it, and no process is left.
# Then a second daemon with the same outputs is KILLED: the others end within 2 s, and the hung one after the 2 s that its
# guard gives it and within 4 s. No stand-in clock reaches the guards, so only this script judges how fast they are.
# The rule of the stop itself is tested with a clock of its own in pkgs/live_sink/stop_order_tests.blood. A quiet machine, not root.
#   STOP_OTHERS_S=3.9  STOP_HUNG_S=19  STOP_KILL_OTHERS_S=2  STOP_KILL_HUNG_S=4
#   STOP_KILL_SPOILED=1 holds the guards for 5 s: the check of the hung one must then fail. The others end all the same, since
#   the daemon's death closes their pipes too.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/output_stop.py "$FM_WORK/run" || fail "an encoder that hangs holds up nobody, and none outlives a killed daemon"
pass "an encoder that hangs holds up nobody, and none outlives a killed daemon"
