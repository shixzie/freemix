#!/bin/sh
# web_guidance_chromium.sh against the real freemixd, with replay on its first input. FM_WEB_BROWSER takes another browser.
# Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN.
FM_WEB_SERVER="${FM_WEB_SERVER:-daemon}"
export FM_WEB_MEDIA="--native-media --allow-replay 1 --replay-dir @WORK@/replay --replay-export-dir @WORK@/exports --replay-max-mib 4096"
. tools/e2e/web_lib.sh
[ "$FM_WEB_BROWSER" != firefox ] || web_install firefox-esr firefox-esr
web_runs "${FM_WEB_RUNS:-3}" web_guidance_chromium
