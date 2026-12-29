#!/bin/sh
# What the Guests page says of a message while the project's disk is slow: the page's own script from
# pkgs/gateway/desk.blood in a real Chromium, against a server that answers as the daemon would.
# Needs chromium and no program of FreeMix. What the daemon answers is held by guest_say_slow_tests.blood.
FM_BIN="${FM_BIN:-/nonexistent}" FM_WEB_SERVER=probe FM_WEB_BROWSER=chromium
export FM_BIN FM_WEB_SERVER FM_WEB_BROWSER
. tools/e2e/web_lib.sh
web_install chromium chromium
web_story 120 python3 -B tools/e2e/web_guest_say.py
