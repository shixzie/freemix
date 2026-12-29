#!/bin/sh
# The control room in a real browser (FM_WEB_BROWSER) against the real freemixd.
#   web_room.sh     three runs; FM_WEB_RUNS changes that
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, and python3. Evidence of one browser on one machine.
# It edits the project's guides while the page is open (SW-014), so it fails on programs without outputs.setGuides.
# The page hides the guides beside a picture older than 1.5 s. If that lasts for a whole wait of 5 s, the script says
# NO VERDICT and ends with 75, which is no pass, but only if the daemon's own counts (show.skipped, show.late) rose
# meanwhile and no run found a fault. Otherwise it fails.
FM_WEB_SERVER="${FM_WEB_SERVER:-daemon}"
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" web_room
