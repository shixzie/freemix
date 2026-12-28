#!/bin/sh
# Live web pages (IN-013) with the real daemon, helper and Chromium: pictures
# with alpha, clicks and typing through the CLI and an agent, the network
# boundary, and recovery from kills, endless loops and memory hogs.
# See browser_lib.sh for what it needs. BROWSER_CASES picks some of browser_input.py's cases.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
. tools/e2e/browser_lib.sh
in_room browser_input.py
