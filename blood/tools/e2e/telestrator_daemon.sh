#!/bin/sh
# The drawing page /draw of the real freemixd in headless Chromium: another device's ink arrives through
# the open stream, and the page does not poll.
# Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" telestrator_daemon
