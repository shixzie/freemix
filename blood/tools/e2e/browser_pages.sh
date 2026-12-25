#!/bin/sh
# Numbers, not a judgement (IN-013): pages of the public internet on the real daemon. They change and can fail, so
# nothing here passes or fails but the daemon itself. BROWSER_RATE is 30 or 60. BROWSER_PAGES picks pages by name.
# BROWSER_SECONDS is how long each is measured (30); with BROWSER_TOGETHER=1 all run at once in one show, for memory.
# See browser_lib.sh for what it needs.
. tools/e2e/browser_lib.sh
in_room browser_pages.py
