#!/bin/sh
# One real call per outbound Opus encoder. Run from blood/ with FM_BIN and a fresh FM_WORK.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install chromium chromium
web_install certutil libnss3-tools
web_install ffmpeg ffmpeg
timeout --foreground 180 python3 -B tools/e2e/rtc_voice.py
