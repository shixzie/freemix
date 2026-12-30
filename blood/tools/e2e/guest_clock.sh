#!/bin/sh
# Two guests over HTTPS whose sound is 0.2 per cent slow and fast (RC-002, AU-004): neither may break off or lose a
# part of a word in FM_SECONDS (170) seconds. Real clocks differ by 0.05 per cent at most and slip as far in 11 minutes.
# At 60; FM_RATES="60 24" for the slowest show too. By the model nothing breaks at any show rate with 0.2 per cent, as
# long as the network does not stall.
# Then, at 60, four guests with true clocks behind a line that stands still (held_line.py): 80 ms may not be heard, 150 and
# 200 ms break a voice once at most and leave nothing out, and the daemon's count of breaks is what a listener hears.
# At the end of that story one guest's microphone is on and gives nothing: the operator is told so, and not of a silent guest.
# FM_GUEST_STORIES="clocks" or "stalls" runs one of the two.
# At the end one guest closes the connection while speaking and an operator removes the other one: Program's recording may
# not have what still waited in the show then (RC-002). Without the drop it has all that was sent.
# No browser and no sound server: the guests send the requests of the guest page, and a listener of an intercom channel
# takes the packets that the listen-only page takes.
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg and python3. It measures times: a quiet machine.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
export PYTHONPATH=tools/e2e
root="$FM_WORK"; bad=0
run() {
    export FM_WORK="$root/$1-$2" FM_RTC_FPS="$2" FM_RTC_CANVAS=320x180; mkdir -p "$FM_WORK"
    web_story 420 python3 -B tools/e2e/guest_clock.py "$1" >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    cut -c1-2000 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { bad=1; tail -8 "$FM_WORK/$1.log" 2>/dev/null | cut -c1-300; }
}
for story in ${FM_GUEST_STORIES:-clocks stalls}; do
    case $story in
        clocks) for rate in ${FM_RATES:-60}; do run clocks "$rate"; done ;;
        stalls) run stalls 60 ;;
        *) echo "FAIL there is no story $story"; exit 1 ;;
    esac
done
[ "$bad" -eq 0 ] || { echo "FAIL guest_clock"; exit 1; }
echo "PASS guest_clock"
