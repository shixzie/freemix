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

# What doctor asks: a line for each library that the helper opens by name, and one for the kernel's Landlock.
libraries=$(timeout 8 "$FM_BIN/freemix-fx-host" --libraries)
printf '%s\n' "$libraries"
printf '%s\n' "$libraries" | grep -Eqx 'libEGL[.]so[.]1 (ok|missing)'
printf '%s\n' "$libraries" | grep -Eqx 'libGLEW[.]so[.]2[.][23] (ok|missing)'
printf '%s\n' "$libraries" | grep -Fqx 'landlock ok'
[ "$(printf '%s\n' "$libraries" | wc -l)" -eq 3 ]
[ "$(timeout 8 "$FM_BIN/freemix-fx-host" --version | cut -d' ' -f1)" = freemix-fx-host ]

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

# No installed plug-ins or SDK. The fixture uses just FFGL's public ABI.
selected=$(mktemp -d "$FM_WORK/effects.XXXXXXXX")
selected=$(cd "$selected" && pwd -P)
cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -o "$selected/mirror.so" tools/e2e/ffgl_fixture.c -l:libGL.so.1
cp tools/e2e/isf_fixture.fs "$selected/history.fs"
# What needs no GLEW comes first. Everything after the shader has an FFGL plug-in in it.
timeout -k 2 25 "$FM_BIN/freemix-fx-probe" "$FM_BIN/freemix-fx-host" --reload
for effect in history.fs mirror.so; do
    if [ "$effect" = mirror.so ] && printf '%s\n' "$libraries" | grep -Eqx 'libGLEW[.]so[.]2[.][23] missing'; then
        echo "NEEDS libglew2.2 or libglew2.3 (Fedora: libGLEW), for the FFGL plug-ins of the rest"
        exit 77
    fi
    log="$FM_WORK/$effect.log"
    timeout -k 2 24 "$FM_BIN/freemix-fx-probe" "$FM_BIN/freemix-fx-host" --approved "$selected" "$effect" >"$log" 2>&1 || {
        cat "$log"
        exit 1
    }
    cat "$log"
    grep -Fq 'OpenGL' "$log"
    grep -Fxq 'Effects: re-enabled with a fresh helper, warmed again and reaped' "$log"
    echo "PASS selected $effect, 24 exact RGBA comparisons on software OpenGL"
done

cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -DFM_ROLE=1 -o "$selected/source.so" tools/e2e/ffgl_fixture.c -l:libGL.so.1
cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -DFM_ROLE=2 -DFM_PROPERTIES -o "$selected/mixer.so" tools/e2e/ffgl_fixture.c -l:libGL.so.1
cp tools/e2e/isf_transition.fs "$selected/transition.fs"
timeout -k 2 20 "$FM_BIN/freemix-fx-probe" "$FM_BIN/freemix-fx-host" --live "$selected"
cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -DFM_ROLE=1 -DFM_FAILURES -o "$selected/fault.so" tools/e2e/ffgl_fixture.c -l:libGL.so.1
timeout -k 2 25 "$FM_BIN/freemix-fx-probe" "$FM_BIN/freemix-fx-host" --faults "$selected"

# Directory selection only. The inventory process must survive a bad
# shader, a disallowed link and an unresponsive initializer, then continue.
cc -std=c11 -Wall -Wextra -Werror -shared -fPIC -DFM_SLOW_SCAN -o "$selected/blocked.so" tools/e2e/ffgl_fixture.c -l:libGL.so.1
ln -s history.fs "$selected/link.fs"
printf '%s\n' '/*{"ISFVSN":"2"}*/' 'void main() { gl_FragColor = missingVariable; }' >"$selected/broken.fs"
# A one-pixel test resource. Only the named shader gets to use this file.
python3 -I - "$selected/photo.png" <<'PY'
import struct, sys, zlib
def chunk(kind, data):
    return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data))
header = struct.pack(">IIBBBBB", 1, 1, 8, 6, 0, 0, 0)
with open(sys.argv[1], "xb") as out:
    out.write(b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header))
    out.write(chunk(b"IDAT", zlib.compress(b"\0\x80\x10\x40\xff")) + chunk(b"IEND", b""))
PY
cat >"$selected/photo.fs" <<'ISF'
/*{"ISFVSN":"2","IMPORTED":{"tilePhoto":{"PATH":"./photo.png"}}}*/
void main() { gl_FragColor = IMG_THIS_NORM_PIXEL(tilePhoto); }
ISF
cp "$selected/photo.fs" "$selected/unapproved.fs"
status=0
timeout -k 2 30 "$FM_BIN/freemix-fx-host" --scan "$selected" --image photo.fs photo.png >"$FM_WORK/inventory.jsonl" || status=$?
cat "$FM_WORK/inventory.jsonl"
test "$status" = 3
python3 -I - "$FM_WORK/inventory.jsonl" <<'PY'
import json, sys
with open(sys.argv[1], encoding="utf8") as file:
    entries = [json.loads(row) for row in file]
names = [entry["file"] for entry in entries]
assert names == sorted(set(names)) and len(names) == 11, names
rows = {entry["file"]: entry for entry in entries}
assert {name for name in names if not rows[name]["loaded"]} == {"blocked.so", "broken.fs", "link.fs", "unapproved.fs"}
assert rows["photo.fs"]["info"]["role"] == "source"
assert "requires approval" in rows["unapproved.fs"]["detail"]
assert "timed out" in rows["blocked.so"]["detail"]
assert "missingVariable" in rows["broken.fs"]["detail"] and "0:2" in rows["broken.fs"]["detail"]
for leaf, role in [("mirror.so", "effect"), ("mixer.so", "mixer"), ("source.so", "source")]:
    info = rows[leaf]["info"]
    assert info["role"] == role and info["name"] == "Mirror" and info["id"].startswith("FM0")
    assert info["version"] == "2.3" and info["format"] == "FFGL"
    assert info["parameters"][0]["initial"] == 0.25 and info["parameters"][5]["fft_bins"] == 513
params = rows["mixer.so"]["info"]["parameters"]
assert [item["name"] for item in params[6]["choices"]] == ["Off", "Blend", "Full"]
assert [item["value"] for item in params[6]["choices"]] == [0, 5, 9]
assert params[7]["range"] == {"low": -2, "high": 8} and params[8]["type_code"] == 0
assert rows["history.fs"]["info"]["uniforms"][1]["name"] == "blue"
assert rows["transition.fs"]["info"]["role"] == "mixer"
print("PASS isolated inventory: 7 loaded, blocked initializer timed out, symlink, unapproved image and line-2 shader error refused")
PY
