#!/bin/sh
# Numbers, not a judgement (IN-013): pages of the public internet on the real daemon. They change and can fail, so
# nothing here passes or fails but the daemon itself. BROWSER_RATE is 30 or 60. BROWSER_PAGES picks pages by name.
# BROWSER_SECONDS is how long each is measured (30); with BROWSER_TOGETHER=1 all run at once in one show, for memory.
# See browser_lib.sh for what it needs.
# Outside its work folder it changes a folder in /tmp and the user fmbrowser, and puts it back at its end.
. tools/e2e/browser_lib.sh
# Our own page needs no network, so it is measured before the others are asked for.
if [ "${FM_NETWORK:-0}" != 1 ] && [ "${BROWSER_PAGES:-overlay}" = overlay ]; then
    own_alone=${BROWSER_PAGES:-}
    export BROWSER_PAGES=overlay
    in_room browser_pages.py
    [ -z "$own_alone" ] || exit 0
fi
asks_network "pages of the public internet; BROWSER_PAGES=overlay takes our own alone"
in_room browser_pages.py
