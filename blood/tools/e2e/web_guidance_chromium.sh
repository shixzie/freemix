#!/bin/sh
# Names, descriptions, keyboard, help and questions of every gateway page in a real headless Chromium,
# served by freemix-web-probe over loopback.
#   web_guidance_chromium.sh     three runs; FM_WEB_RUNS changes that
# Needs freemix-web-probe in $FM_BIN, chromium and python3. It reads Chromium's own accessibility tree.
# It is not a screen reader: VoiceOver on a Mac and on an iPhone still has to be tried by a person.
. tools/e2e/web_lib.sh
web_runs "${FM_WEB_RUNS:-3}" "$(basename "$0" .sh)"
