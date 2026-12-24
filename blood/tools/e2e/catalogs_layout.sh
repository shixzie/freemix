#!/bin/sh
# The browser pages in Arabic, in long words and in the browser's own language, in a real browser.
#   catalogs_layout.sh     three runs; FM_WEB_RUNS changes that, FM_WEB_SERVER=daemon takes the real daemon and then
#                          the guest, drawing, social and viewer pages too; FM_WEB_BROWSER=firefox takes Firefox
# Needs freemix-verify and freemix-web-probe in $FM_BIN (and freemixd, freemix-cli for the daemon).
# It judges boxes, not the wording: nobody who speaks Arabic has read locale/ar.po.
. tools/e2e/web_lib.sh
[ -x "$FM_BIN/freemix-verify" ] || { echo "FAIL freemix-verify is not built"; exit 1; }
[ "$FM_WEB_BROWSER" != firefox ] || web_install firefox-esr firefox-esr
web_runs "${FM_WEB_RUNS:-3}" catalogs_layout_chromium
if [ "$FM_WEB_SERVER" != probe ]; then
    export FM_WEB_SERVER=daemon-tls FM_WEB_MEDIA=--native-media
    web_runs "${FM_WEB_RUNS:-3}" catalogs_layout_more
fi
