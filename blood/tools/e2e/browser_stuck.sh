#!/bin/sh
# Looks for a browser helper that keeps a processor busy for nothing (IN-013): it starts and breaks the real helper
# BROWSER_CYCLES times (200), playing freemixd's side of its pipes, and watches its processor time and system calls.
# See browser_lib.sh for what it needs.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
. tools/e2e/browser_lib.sh
add_packages strace
in_room browser_stuck.py
