#!/bin/sh
# The T-bar of the control room in a real browser (FM_WEB_BROWSER) against the real freemixd, judged by its recording.
#   web_room_bar.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, ffmpeg and python3.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_install ffmpeg ffmpeg
web_runs "${FM_WEB_RUNS:-3}" web_room_bar
