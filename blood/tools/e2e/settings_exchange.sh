#!/bin/sh
# Settings files between two projects (RC-013), with freemix-cli alone: a show full of planted stream keys, passwords,
# title texts and paths is exported, and the file is planned and imported into another show with secrets of its own.
# Nothing planted may be in the file, in what the commands say or in the other show; a plan, a conflict and a wrong
# revision change no byte; every import changes exactly what its plan listed.
. tools/e2e/lib.sh
need python3
need_binary freemix-cli
timeout --foreground 240 python3 -B tools/e2e/settings_exchange.py || fail "settings_exchange: see above"
pass "settings_exchange"
