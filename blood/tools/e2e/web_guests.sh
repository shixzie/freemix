#!/bin/sh
# The guest lobby from /guests in a real browser (FM_WEB_BROWSER) against the real freemixd over
# HTTPS, with guests that speak the guest page's own requests.
#   web_guests.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and root for the browser; where Chromium is a snap, an
# ordinary user with FM_WORK in a folder of the home. In Chromium axe-core of tools/ci/peers.sh looks at the page as well; without it the rest is judged, and the end is 77.
FM_WEB_SERVER=daemon-tls
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_guests
[ "$FM_WEB_BROWSER" != chromium ] || want_peer axe-core axe.tgz
