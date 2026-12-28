#!/bin/sh
# OR-012. Eight local inputs, including one with four audio channels. The separate
# directories may share one device. This case checks routing and recovery.
# REPLAY_ROOTS_CHANNELS=2 checks the default stereo station instead.
# REPLAY_ROOTS_FPS=30 (default), 60, 120 or 240. Every frame of the
# protected five seconds must be present and synchronized at every rate.
# At 30 fps, also load the twentieth named bin, cue beyond the first
# playlist window, build its full reel and reopen the saved deck (OR-013).
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_binary freemixd
need_binary freemix-cli
python3 -B -u tools/e2e/replay_roots.py || fail "replay_roots: see above"
pass "replay_roots"
