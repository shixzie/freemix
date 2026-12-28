#!/bin/sh
# GX-009 with a real daemon and real encoders: the key and the fill of one moving graphic stay one pair while the encoders fall
# behind. Every picture of the graphic carries its number. The machine is crowded, and then the key's encoder and the fill's encoder
# are each stopped for some seconds. Both files must hold the same number of pictures, and picture n of one must carry the same number
# as picture n of the other. Fails too if nothing moved or nothing fell behind, because then it proved nothing.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe
need_ffmpeg srt
need_binary freemixd
python3 -I tools/e2e/key_fill_load.py "$FM_BIN/freemixd" "$FM_WORK" || fail "key and fill stay a pair under load"
pass "key and fill stay a pair under load"
