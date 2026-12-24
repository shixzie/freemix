#!/bin/sh
# A person on /draw in headless Chromium and an agent draw on the real freemixd, which records two outputs at once:
# output 1 carries the drawing, output 2 does not. The files decide.
# Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN, ffmpeg with libx264.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_install ffmpeg ffmpeg
web_runs "${FM_WEB_RUNS:-3}" telestrator_show
