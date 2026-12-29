#!/bin/sh
# The web door without TLS of the real freemixd has 256 places: 400 connections that say nothing, 400 whose bodies never
# come and 400 that ask for pictures and read none neither stay all nor keep a new page out, and a page in use keeps its connection. Needs freemixd in $FM_BIN.
. tools/e2e/lib.sh
need python3
need_binary freemixd
timeout --foreground 200 python3 -B tools/e2e/plain_places.py || fail "plain_places"
pass "plain_places"
