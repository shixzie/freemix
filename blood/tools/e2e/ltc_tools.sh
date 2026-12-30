#!/bin/sh
# Checks what the ltc_*.sh scripts compare with, ltcgen and ltcdump, which tools/ci/peers.sh builds: evidence only, never shipped.
# ltc-tools 0.7.0 (GPL-2) on libltc 1.3.2 (LGPL-3), both by Robin Gareus; Debian no longer has ltc-tools.
. tools/e2e/lib.sh
want_peer ltc-tools bin/ltcgen
want_peer ltc-tools bin/ltcdump
D="$FM_PEERS/ltc-tools/bin"
"$D/ltcgen" -f 25/1 -t 01:00:00:00 -l 00:00:01:00 "$FM_WORK/a.wav" >"$FM_WORK/ltcgen.log" 2>&1 || { tail -5 "$FM_WORK/ltcgen.log"; fail "ltcgen does not run"; }
[ "$("$D/ltcdump" "$FM_WORK/a.wav" | grep -c '|  *[0-9]')" -ge 25 ] || fail "ltcdump does not read ltcgen"
echo "PASS ltc_tools"
