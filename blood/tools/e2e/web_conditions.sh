#!/bin/sh
# The tally page of the real freemixd under a phone's conditions. Its network is web_relay.py, a model of delay, loss and silence.
FM_WEB_SERVER=daemon
export FM_WEB_RELAY=1
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_conditions_chromium
