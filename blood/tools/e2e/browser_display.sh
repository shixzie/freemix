#!/bin/sh
# Opaque web pages on a display of their own (IN-013) with the real daemon, helper and Chromium: the trial, the
# change of way on air, clicks, zoom, pins by the CLI, the rate of both ways, and a Chromium that cannot do it.
# See browser_lib.sh for what it needs. BROWSER_CASES picks some of browser_display.py's cases.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
. tools/e2e/browser_lib.sh
in_room browser_display.py
