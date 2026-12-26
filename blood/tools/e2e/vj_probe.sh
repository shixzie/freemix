#!/bin/sh
set -eu
bin="$FM_BIN/freemix-vj-probe"
cat >"$FM_WORK/expected" <<'END'
signal rate=30000/1001 frames=6 samples=9609 tones=3 resets=1 retired=1 markers=16,106,103,16,106,16
signal rate=60000/1001 frames=6 samples=4804 tones=3 resets=1 retired=1 markers=16,106,105,16,106,16
grid rate=60000/1001 frames=61 pixels=31232 seek=16 speed=3/2 release=32 fade=A-B-A
clock milli_bpm=125000 lost=2 quarter_ns=3000000000 frames=101,201 tapped=120000
END
for run in 1 2; do
    for mode in signal grid clock; do
        timeout 5 "$bin" "$mode"
    done >"$FM_WORK/actual"
    diff -u "$FM_WORK/expected" "$FM_WORK/actual"
done
cat "$FM_WORK/actual"
for args in '' 'grid extra' 'signal extra' 'clock extra' 'unknown'; do
    code=0
    timeout 2 "$bin" $args >"$FM_WORK/out" 2>"$FM_WORK/error" || code=$?
    test "$code" = 1
    test ! -s "$FM_WORK/out"
    grep -Fxq 'usage: freemix-vj-probe signal|grid|clock|clips A.mov B.mov' "$FM_WORK/error"
done
echo 'PASS offline VJ clock, deck and audio modulation'
