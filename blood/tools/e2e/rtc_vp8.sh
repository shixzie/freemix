#!/bin/sh
# One real call per VP8 backend. Run from blood/ with FM_BIN and a fresh FM_WORK.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
# Direct encoding requires the canvas to match the return size.
FM_RTC_CANVAS=640x360 FM_RTC_FPS=25 timeout --foreground 180 python3 -B tools/e2e/rtc_vp8.py
