#!/bin/sh
# A long playlist with time-of-day starts on real media (OR-015): the daemon is killed with SIGKILL at bad
# moments and started again, and its Program recordings are judged against the schedule.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, python3 and the system's zone files.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/schedule_restart.py
