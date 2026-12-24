#!/bin/sh
# Camera presets of the control room in a real browser against the real freemixd and a model of a VISCA camera.
#   web_room_camera.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and python3.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_room_camera
