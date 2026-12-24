#!/bin/sh
# The control room in a real browser (FM_WEB_BROWSER) against the real freemixd.
#   web_room.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and python3. Evidence of one browser on one machine.
FM_WEB_SERVER="${FM_WEB_SERVER:-daemon}"
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_room
