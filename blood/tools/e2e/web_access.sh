#!/bin/sh
# Accessibility checks of every served page with axe-core, fetched at run time and checked against its published digest.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-1}" web_access_chromium
