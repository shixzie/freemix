#!/bin/sh
# Guards the size of the daemon build. What makes it explode:
# - A `defer`, or a direct call of SessionIo or the session server, in a function that also has a
#   `provide` with stateful layers. A deferred action is copied to every early exit after it, and each
#   copy is solved together with all those layers. Two of them in serve_listeners took 7 GiB. Put the
#   call behind the one expression that needs it, in a small @inline(never) function.
# - A second `provide` branch in the stage chain of apps/freemixd/main.blood that leads to the rest of
#   the daemon: each copies all of it.
# - SessionIo or the session server within reach of the HTTP exchange; pkgs/session_io/door.blood
#   keeps them apart. The compiler then dies on a 32 GiB machine (`arena_out_of_memory`).
# Fails with a second copy of the reactor, or above MEM_BUDGET_MIB (15360) at BLOOD_JOBS (8). On
# 2026-12-24 it took 13233 MiB and 117 s; with 4 jobs 13011 and 121 s, with 2 jobs 12911 and 167 s.
# Runs every check before it fails. Builds from scratch.
. tools/e2e/lib.sh
. tools/e2e/mem_lib.sh
need nm awk setsid
export BLOOD_JOBS="${BLOOD_JOBS:-8}"
budget="${MEM_BUDGET_MIB:-15360}"
rm -rf "$DBS/guard"
capped guard "${MEM_LIMIT_S:-600}" 2500 blood build --dev --db "$DBS/guard" freemixd_main.main -o "$FM_WORK/freemixd" >"$FM_WORK/result" || true
cat "$FM_WORK/result"
rm -rf "$DBS/guard"
peak=$(sed -n 's/.*peak_rss_mib=\([0-9]*\).*/\1/p' "$FM_WORK/result")
if ! grep -q ' exit code=0 ' "$FM_WORK/result" || [ ! -x "$FM_WORK/freemixd" ]; then
    tail -n 5 "$FM_WORK/guard.log" >&2
    fail "the daemon builds (it had taken $peak MiB)"
fi
# Every check runs, so that one failure cannot hide another.
failures=""
missed() { echo "MISS $1"; failures="$failures; $1"; }
if [ "$peak" -le "$budget" ]; then pass "the daemon build stays within $budget MiB (took $peak)"
else missed "the daemon build stays within $budget MiB (took $peak)"; fi
nm "$FM_WORK/freemixd" >"$FM_WORK/names"
for name in serve_listeners serve_web bound_server_turn; do
    copies=$(grep -cE '[.]'"$name"'_[0-9a-f]+[$]' "$FM_WORK/names" || true)
    if [ "$copies" -eq 1 ]; then pass "one copy of $name"; else missed "one copy of $name (found $copies)"; fi
done
if "$FM_WORK/freemixd" version >/dev/null; then pass "freemixd version"; else missed "freemixd version"; fi
[ -z "$failures" ] || fail "${failures#; }"
