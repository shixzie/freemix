#!/bin/sh
# A picture that would contain itself is refused in words at every door, and a clean route is without overlays (IN-024). On the
# real daemon: console, agent, vMix function and project file; the clean route is judged on its own recording.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/cycle_daemon.py
