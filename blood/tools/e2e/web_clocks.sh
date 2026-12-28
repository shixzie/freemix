#!/bin/sh
# Clocks and a scoreboard from /clocks in a real browser (FM_WEB_BROWSER) against the real freemixd:
# a tablet, an administrator's page and a viewer's phone at once.
#   web_clocks.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_clocks
