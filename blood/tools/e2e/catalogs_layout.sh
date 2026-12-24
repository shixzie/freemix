#!/bin/sh
# The browser pages in Arabic, in long words and in the browser's own language, in a real headless Chromium.
#   catalogs_layout.sh     three runs; FM_WEB_RUNS changes that, FM_WEB_SERVER=daemon takes the real daemon
# Needs freemix-verify and freemix-web-probe in $FM_BIN (and freemixd, freemix-cli for the daemon).
# It judges boxes, not the wording: nobody who speaks Arabic has read locale/ar.po.
. tools/e2e/web_lib.sh
[ -x "$FM_BIN/freemix-verify" ] || { echo "FAIL freemix-verify is not built"; exit 1; }
web_runs "${FM_WEB_RUNS:-3}" catalogs_layout_chromium
