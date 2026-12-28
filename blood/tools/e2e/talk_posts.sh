#!/bin/sh
# A client that posts its microphone in pieces of 40 and 60 ms (AU-004, AU-008): every word has to be whole at a
# listener of the channel, although each post comes up to 7 ms late, and how long after the microphone it begins.
# Studio's 20 ms beside them, every third post 9 ms late. FM_WORDS (25) words of each length, in a show at 60 and in one
# at 25; FM_RATES="60 25".
# It cannot see a loss of less than 12 ms that leaves no silence, nor what is lost only in words that it does not judge
# because a post was late, 40 per cent of them at most. It says whose fault that was, its own or the daemon's, and how much
# sound its sender left out. A daemon that leaves a question open for 2 s, or refuses a post that came in time, fails it.
# No browser and no sound server: the listener takes the packets that the listen-only page takes.
# Needs freemixd and freemix-cli in $FM_BIN, and python3. It measures times: a quiet machine.
. tools/e2e/web_lib.sh
for name in freemixd freemix-cli; do [ -x "$FM_BIN/$name" ] || { echo "FAIL $name is not built"; exit 1; }; done
export PYTHONPATH=tools/e2e
root="$FM_WORK"; bad=0
for rate in ${FM_RATES:-60 25}; do
    export FM_WORK="$root/posts-$rate" FM_RTC_FPS="$rate" FM_RTC_CANVAS=320x180; mkdir -p "$FM_WORK"
    web_story 300 python3 -B tools/e2e/talk_posts.py >"$FM_WORK/out" 2>&1 && code=0 || code=$?
    cut -c1-2000 "$FM_WORK/out"
    [ "$code" -eq 0 ] || { bad=1; tail -8 "$FM_WORK/posts.log" 2>/dev/null | cut -c1-300; }
done
[ "$bad" -eq 0 ] || { echo "FAIL talk_posts"; exit 1; }
echo "PASS talk_posts"
