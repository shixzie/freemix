#!/bin/sh
# Accessibility checks of every served page with axe-core, which tools/ci/peers.sh fetched.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
peer_file axe-core axe.tgz
web_runs "${FM_WEB_RUNS:-1}" web_access_chromium
