#!/bin/sh
# The same stories of the real freemixd over HTTPS: its own CA is trusted in a throwaway NSS database, never by ignoring errors.
# Needs freemixd, freemix-cli and freemix-web-probe (for pairing) in $FM_BIN.
FM_WEB_SERVER=daemon-tls
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" ${FM_WEB_STORIES:-web_tls_chromium web_operator_chromium web_title_preview_chromium web_tally_chromium}
