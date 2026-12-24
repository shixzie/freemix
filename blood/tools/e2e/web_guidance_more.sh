#!/bin/sh
# Guidance and keyboard of the guest, drawing, social and viewer pages of the real freemixd over HTTPS, in English,
# Spanish and Arabic. FM_WEB_BROWSER takes another browser. Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN.
FM_WEB_SERVER=daemon-tls
export FM_WEB_MEDIA="${FM_WEB_MEDIA:---native-media}"
. tools/e2e/web_lib.sh
[ "$FM_WEB_BROWSER" != firefox ] || web_install firefox-esr firefox-esr
web_runs "${FM_WEB_RUNS:-3}" web_guidance_more
