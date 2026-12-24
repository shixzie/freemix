#!/bin/sh
# Timed starts of a running daemon while the clock does what clocks do (OR-015, SW-013): both daylight saving changes, midnight,
# the end of a month, of a leap February and of a year, steps of two seconds as NTP makes them, and a leap second.
# libfaketime moves only the daemon's wall clock; its frames go on by the machine's own. The judge has its own zone rules (Python).
. tools/e2e/lib.sh
need python3
need_binary freemixd
need_binary freemix-cli
find_faketime() { FAKETIME_LIBRARY=$(find /usr/lib /usr/local/lib -name libfaketimeMT.so.1 2>/dev/null | head -1); export FAKETIME_LIBRARY; }
find_faketime
if [ -z "$FAKETIME_LIBRARY" ] || ! python3 -c 'import zoneinfo; zoneinfo.ZoneInfo("Europe/Madrid")' 2>/dev/null; then
    { apt-get update -q && apt-get install -y -q faketime tzdata; } >"$FM_WORK/apt.log" 2>&1 || { tail -5 "$FM_WORK/apt.log"; fail "faketime and tzdata cannot be installed"; }
    find_faketime
fi
[ -n "$FAKETIME_LIBRARY" ] || fail "libfaketime is missing"
python3 -B tools/e2e/schedule_clock.py
