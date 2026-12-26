#!/bin/sh
# A built-in channel swap exercises the isolated process and frame exchange.
set -eu
timeout 20 "$FM_BIN/freemix-fx-probe" "$FM_BIN/freemix-fx-host" >"$FM_WORK/effects.log" 2>&1 || {
    cat "$FM_WORK/effects.log"
    exit 1
}
cat "$FM_WORK/effects.log"
grep -Fxq 'Effects: 12 RGBA frames matched; 5 warm, 7 showable; one in flight; reaped' "$FM_WORK/effects.log"
echo 'PASS isolated effects helper: built-in channel swap, warm-up and shutdown'
grep -Fxq 'Effects: re-enabled with a fresh helper, warmed again and reaped' "$FM_WORK/effects.log"

# Keep the helper's file-size limit at zero: capture output through a pipe.
plan=$(timeout 8 "$FM_BIN/freemix-fx-host" --inspect-isf 320 180 <<'ISF'
/*{
  "ISFVSN":"2",
  "INPUTS":[{"TYPE":"float","NAME":"blue","DEFAULT":0.75}],
  "PASSES":[{"TARGET":"wash","WIDTH":"$WIDTH/2","HEIGHT":"$HEIGHT/2"},{}]
}*/
void main() { gl_FragColor = vec4(0.25, 0.5, blue, 1.0); }
ISF
)
printf '%s\n' "$plan"
for part in '"name":"blue"' '"initial":0.75' '"target":"wash"' '"width":160' '"height":90' '"target_bytes":288000' '"body_line":5'; do
    printf '%s\n' "$plan" | grep -Fq "$part"
done
status=0
diagnostic=$(timeout 8 "$FM_BIN/freemix-fx-host" --inspect-isf 320 180 2>&1 <<'ISF'
/*{
  "ISFVSN":"2",
  "INPUTS":[{"TYPE":"float","NAME":"blue","MAX":1,
             "DEFAULT":2}]
}*/
void main() { gl_FragColor = vec4(blue); }
ISF
) || status=$?
printf '%s\n' "$diagnostic"
test "$status" = 1
printf '%s\n' "$diagnostic" | grep -Fq 'ISF line 4:'
printf '%s\n' "$diagnostic" | grep -Fq 'DEFAULT above MAX'
echo 'PASS offline ISF inspection: typed input, two passes and original line diagnostic'

# The CI image has Mesa. Keep software rendering explicit in this diagnostic.
result=0
output=$(timeout -k 2 15 env -i PATH=/usr/bin:/bin LC_ALL=C MESA_SHADER_CACHE_DISABLE=true LP_NUM_THREADS=1 LIBGL_ALWAYS_SOFTWARE=1 "$FM_BIN/freemix-fx-host" --prove-isf-gl </dev/null 2>&1) || result=$?
printf '%s\n' "$output"
test "$result" = 0
printf '%s\n' "$output" | grep -Fxq 'PASS ISF GL: 3 x 8x4 RGBA8, line 8 diagnostic, original program retained'
