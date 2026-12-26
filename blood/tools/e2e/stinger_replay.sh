#!/bin/sh
# Long 1080p Stingers on several mixes at once while two cameras are stored and a deck plays on Program (SW-003, OR-013): the
# bytes of their pictures against the bound, every picture of one of the mixes and of the deck, and what the daemon counts
# as held for all of them. See stinger_replay.py.
#   STINGERS_AT_ONCE="4 8" picks how many start together. KNOWN LIMIT: with eight 1080p30 mixes beside the replay the show thread
#   needs 25 of its 33 ms before the first Stinger; eight at once keep every picture in memory, but the show skips ticks.
# A machine with fewer than 32 cores may be behind before the first Stinger, or not load the clips in time, by the cameras, the store and the mixes alone. Then the
# script says NO VERDICT and ends with 75: nothing was learnt about Stingers. The daemon must end in order all the same, and a
# machine with 32 cores gets no such excuse. It has passed with 32 cores and never with 8; nobody has tried a number between.
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl
need_binary freemixd
need_binary freemix-cli
. tools/e2e/url_server.sh
code=0; python3 -B -u tools/e2e/stinger_replay.py || code=$?
[ "$code" != 75 ] || exit 75
[ "$code" = 0 ] || fail "stinger_replay: see above"
pass "stinger_replay"
