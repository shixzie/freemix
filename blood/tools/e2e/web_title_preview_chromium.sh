#!/bin/sh
# The title editor's preview of unsaved text in a real headless Chromium, served by freemix-web-probe over loopback.
#   web_title_preview_chromium.sh     five runs; FM_WEB_RUNS changes that
# Needs freemix-web-probe in $FM_BIN, chromium and python3. Evidence of one browser on one machine, not of a phone.
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-5}" "$(basename "$0" .sh)"
