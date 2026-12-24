#!/bin/sh
# The three stories in headless Firefox ESR over WebDriver BiDi, against the real freemixd over HTTPS and HTTP.
FM_WEB_BROWSER=firefox FM_WEB_SERVER=daemon-tls
. tools/e2e/web_lib.sh
web_install firefox-esr firefox-esr
stories="${FM_WEB_STORIES:-web_operator_chromium web_title_preview_chromium web_tally_chromium}"
web_runs "${FM_WEB_RUNS:-3}" $stories
FM_WEB_SERVER=daemon
web_runs "${FM_WEB_RUNS:-1}" $stories
