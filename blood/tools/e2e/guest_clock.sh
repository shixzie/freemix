#!/bin/sh
# Two guests over HTTPS whose sound is 0.2 per cent slow and fast (RC-002, AU-004): neither may break off or lose a
# part of a word in FM_SECONDS (170) seconds, which is what real clocks need half an hour for. FM_RATES="60".
# No browser and no sound server: the guests send the requests of the guest page, and a listener of an intercom channel
# takes the packets that the listen-only page takes.
# Needs freemixd and freemix-cli in $FM_BIN, and python3. It measures times: a quiet machine.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
export PYTHONPATH=tools/e2e
root="$FM_WORK"; bad=0
for rate in ${FM_RATES:-60}; do
    export FM_WORK="$root/clocks-$rate" FM_RTC_FPS="$rate" FM_RTC_CANVAS=320x180; mkdir -p "$FM_WORK"
    web_story 420 python3 -B tools/e2e/guest_clock.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    cut -c1-2000 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { bad=1; tail -8 "$FM_WORK/clocks.log" 2>/dev/null | cut -c1-300; }
done
[ "$bad" -eq 0 ] || { echo "FAIL guest_clock"; exit 1; }
echo "PASS guest_clock"
