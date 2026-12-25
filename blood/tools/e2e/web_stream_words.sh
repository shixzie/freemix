#!/bin/sh
# What the control room in a real browser and an agent say about failed streams and about streaming services, against
# the real freemixd. No service is contacted.  web_stream_words.sh: one run; FM_WEB_RUNS changes that.
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, ffmpeg and python3.
FM_WEB_SERVER=daemon
. tools/e2e/web_lib.sh
web_install ffmpeg ffmpeg
web_runs "${FM_WEB_RUNS:-1}" web_stream_words
