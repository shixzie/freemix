#!/bin/sh
# Tally, title preview and operator pages of the real freemixd in headless Chromium, over HTTP on loopback.
# Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-5}" ${FM_WEB_STORIES:-web_operator_chromium web_title_preview_chromium web_tally_chromium}
