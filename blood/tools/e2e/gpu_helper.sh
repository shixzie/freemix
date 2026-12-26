#!/bin/sh
# Only the fixture can render on a software device. The production entry must refuse it.
set -eu
icd=$(ls /usr/share/vulkan/icd.d/lvp_icd*.json 2>/dev/null | head -1)
[ -n "$icd" ] || { echo 'NEEDS Mesa lavapipe'; exit 77; }
export VK_DRIVER_FILES="$icd"
code=0
"$FM_BIN/freemix-gpu" 65 37 render || code=$?
[ "$code" = 2 ] || { echo 'FAIL production accepted test arguments'; exit 1; }
code=0
"$FM_BIN/freemix-gpu-rig" "$FM_BIN/freemix-gpu" >"$FM_WORK/hardware.log" 2>&1 || code=$?
[ "$code" = 1 ] && grep -q 'unexpected device policy' "$FM_WORK/hardware.log" || { cat "$FM_WORK/hardware.log"; exit 1; }
echo 'PASS hardware-only rig refused a software-only machine'
"$FM_BIN/freemix-gpu-rig" "$FM_BIN/freemix-gpu" "$FM_BIN/freemix-gpu-fixture" >"$FM_WORK/rig.log" 2>&1 || { cat "$FM_WORK/rig.log"; exit 1; }
cat "$FM_WORK/rig.log"
[ "$(grep -c 'child reaped and released' "$FM_WORK/rig.log")" = 7 ]
[ "$(grep -c 'Device, .* bytes match CPU' "$FM_WORK/rig.log")" = 8 ]
[ "$(grep -c 'Decline, .* bytes match CPU' "$FM_WORK/rig.log")" = 2 ]
for path in NoCard Dead Late Mismatch BadSum; do grep -q "$path, .* bytes match CPU" "$FM_WORK/rig.log"; done
echo 'PASS isolated GPU helper: hardware policy, reused stages, declines, lost child, deadline, stale tag, corrupt sum, CPU fallback and fresh session'

# Exercise the sibling launch separately: it deliberately drops the driver's
# environment overrides. The CI worker has no hardware device.
code=0
"$FM_BIN/freemix-gpu-rig" --installed >"$FM_WORK/installed.log" 2>&1 || code=$?
cat "$FM_WORK/installed.log"
case "$code" in
    0) test "$(grep -c 'Path.Device, .* bytes match CPU' "$FM_WORK/installed.log")" = 4
       grep -q 'live: child reaped and released' "$FM_WORK/installed.log" ;;
    1) grep -q 'unexpected device policy' "$FM_WORK/installed.log" ;;
    *) exit 1 ;;
esac
sh apps/freemix-gpu-rig/concurrent.sh
timeout -k 3 60 "$FM_BIN/freemix-gpu-rig" --program-fixture "$FM_BIN/freemix-gpu-fixture"
