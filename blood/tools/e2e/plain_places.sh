#!/bin/sh
# The web door without TLS of the real freemixd has 256 places: 400 connections that say nothing, 400 whose bodies never
# come and 400 that ask for pictures and read none neither stay all nor keep a new page out, and a page in use keeps its connection. Needs freemixd
# and freemix-cli in $FM_BIN.
#   plain_places.sh [CROWD]...     only these of the three crowds, by their numbers
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
timeout --foreground 200 python3 -B tools/e2e/plain_places.py "$@" || fail "plain_places"
pass "plain_places"
