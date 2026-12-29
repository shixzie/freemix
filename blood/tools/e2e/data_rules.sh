#!/bin/sh
# One row of a CSV file drives a number with decimals and separators, a date in another time zone and an element that is there or
# not, in front of the real freemixd. Program is recorded while the element is there, gone and back, and judged against titles
# that were typed and designed by hand. A design edit that takes the element away does not stop the row, and undo brings it back as
# the newest row says. A daemon without the data feed file shows the element again. No root, no network.
#   RULES_BREAK=twin         leaves the element in the twin that must not have it: the run must then fail
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264, and python3.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
timeout --foreground 400 python3 -B -u tools/e2e/data_rules.py || fail "data rules"
pass "data_rules"
