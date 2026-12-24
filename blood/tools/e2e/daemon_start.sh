#!/bin/sh
# freemixd starts within FM_START_LIMIT (5) seconds, FM_STARTS (1000) times, FM_START_HANDS (4) at once, on a machine with twice as many
# busy loops as cores: with and without telephone calls, and with a registrar that never answers. A slow start is shown with its trace.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
web_install ffmpeg ffmpeg
web_install strace strace
export PYTHONPATH=tools/e2e
exec timeout 860 python3 -B tools/e2e/daemon_start.py "${FM_STARTS:-1000}" "${FM_START_HANDS:-4}" "${FM_START_LIMIT:-5}"
