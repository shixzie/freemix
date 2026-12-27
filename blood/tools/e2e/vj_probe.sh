#!/bin/sh
set -eu
bin="$FM_BIN/freemix-vj-probe"
cat >"$FM_WORK/expected" <<'END'
signal rate=30000/1001 frames=6 samples=9609 tones=3 resets=1 retired=1 markers=16,106,103,16,106,16
signal rate=60000/1001 frames=6 samples=4804 tones=3 resets=1 retired=1 markers=16,106,105,16,106,16
grid rate=60000/1001 frames=61 pixels=31232 seek=16 speed=3/2 release=32 fade=A-B-A
clock milli_bpm=125000 lost=2 quarter_ns=3000000000 frames=101,201 tapped=120000
slices frames=80 pixels=5120 crop=4x4 turns=4 flips=4 corners=3 rgba=exact mask=32
pixels slots=512 rgb=200,40,80 grb=128,0,0 rgbw=60,44,0,40
lighting universe=257 slots=512 artdmx=530 sacn=638 priority=120->100->lost
learn universe=7 coarse=3 fine=1 u8=18 u16=4660
END
for run in 1 2; do
    for mode in signal grid clock slices pixels lighting learn; do
        timeout 5 "$bin" "$mode"
    done >"$FM_WORK/actual"
    diff -u "$FM_WORK/expected" "$FM_WORK/actual"
done
cat "$FM_WORK/actual"
for args in '' 'grid extra' 'signal extra' 'clock extra' 'slices extra' 'pixels extra' 'lighting extra' 'learn extra' 'prepare' 'prepare A' 'prepare A B extra' 'unknown'; do
    code=0
    timeout 2 "$bin" $args >"$FM_WORK/out" 2>"$FM_WORK/error" || code=$?
    test "$code" = 1
    test ! -s "$FM_WORK/out"
    grep -Fxq 'usage: freemix-vj-probe signal|grid|clock|slices|pixels|lighting|learn|clips A.mov B.mov|prepare A B' "$FM_WORK/error"
done
echo 'PASS offline VJ clock, deck and audio modulation'
