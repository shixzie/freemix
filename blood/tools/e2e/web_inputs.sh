#!/bin/sh
# Adding, naming, moving, replacing and closing inputs, and the look of a virtual one, from /inputs in a real browser (FM_WEB_BROWSER)
# against the real freemixd.   web_inputs.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and root for the browser.
[ "${FM_WEB_SERVER:-}" = daemon-tls ] || FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_inputs
