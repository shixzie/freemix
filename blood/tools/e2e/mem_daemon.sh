#!/bin/sh
# Guards the size of the daemon build. Two things make it explode:
# - A second `provide` branch in the stage chain of apps/freemixd/main.blood that
#   leads to the rest of the daemon: each copies all of it.
# - SessionIo or the session server within reach of the HTTP exchange. The compiler's
#   ownership pass then needs a table of over 20 GiB for one function and dies on a
#   32 GiB machine (`arena_out_of_memory`). pkgs/session_io/door.blood keeps them apart.
# Fails with a second copy of the reactor, or above MEM_BUDGET_MIB (17408) at
# BLOOD_JOBS (8). It took 15291 on 2026-12-24. Builds from scratch: about three minutes.
. tools/e2e/lib.sh
. tools/e2e/mem_lib.sh
need nm awk setsid
export BLOOD_JOBS="${BLOOD_JOBS:-8}"
budget="${MEM_BUDGET_MIB:-17408}"
rm -rf "$DBS/guard"
capped guard "${MEM_LIMIT_S:-600}" 2500 blood build --dev --db "$DBS/guard" freemixd_main.main -o "$FM_WORK/freemixd" >"$FM_WORK/result" || true
cat "$FM_WORK/result"
rm -rf "$DBS/guard"
peak=$(sed -n 's/.*peak_rss_mib=\([0-9]*\).*/\1/p' "$FM_WORK/result")
if ! grep -q ' exit code=0 ' "$FM_WORK/result" || [ ! -x "$FM_WORK/freemixd" ]; then
    tail -n 5 "$FM_WORK/guard.log" >&2
    fail "the daemon builds"
fi
[ "$peak" -le "$budget" ] || fail "the daemon build stays within $budget MiB (took $peak)"
pass "the daemon build stays within $budget MiB (took $peak)"
nm "$FM_WORK/freemixd" >"$FM_WORK/names"
for name in serve_listeners serve_web bound_server_turn; do
    copies=$(grep -cE '[.]'"$name"'_[0-9a-f]+[$]' "$FM_WORK/names" || true)
    [ "$copies" -eq 1 ] || fail "one copy of $name (found $copies)"
    pass "one copy of $name"
done
"$FM_WORK/freemixd" version >/dev/null || fail "freemixd version"
pass "freemixd version"
