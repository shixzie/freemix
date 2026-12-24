#!/bin/sh
# Times the VMX codec in an optimised build: ms a frame at 1080p and 2160p, on
# one thread and on the worker pool. Builds its own binary; needs only blood.
set -eu
: "${FM_WORK:?}"
if command -v lscpu >/dev/null; then lscpu | grep -E '^(Model name|CPU\(s\)|Thread|Flags)' | sed 's/\(Flags:\).*\(avx2\).*/\1 \2/' | cut -c1-120; fi
blood build --release --db "$FM_WORK/db" freemix_omt_probe.main -o "$FM_WORK/omt-probe" >"$FM_WORK/build.log" 2>&1 \
    || { tail -n 40 "$FM_WORK/build.log"; echo "FAIL build"; exit 1; }
timeout 300 "$FM_WORK/omt-probe" bench || { echo "FAIL bench"; exit 1; }
echo "PASS bench"
