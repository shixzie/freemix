#!/bin/sh
# Live web pages (IN-013) with the real daemon, helper and Chromium: pictures
# with alpha, clicks and typing through the CLI and an agent, the network
# boundary, and recovery from kills, endless loops and memory hogs.
# See browser_lib.sh for what it needs. BROWSER_CASES picks some of browser_input.py's cases.
. tools/e2e/browser_lib.sh
in_room browser_input.py
