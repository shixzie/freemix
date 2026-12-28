#!/bin/sh
# The guest lobby from /guests in a real browser (FM_WEB_BROWSER) against the real freemixd over
# HTTPS, with guests that speak the guest page's own requests.
#   web_guests.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN. Root only where Chromium or certutil
# has to be installed first; where Chromium is a snap, an ordinary user with FM_WORK in a folder of the home.
FM_WEB_SERVER=daemon-tls
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_guests
