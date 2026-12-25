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
# - A `fork` in a function that can reach much of the show, above all ControlSurface or TimecodeLine. At
#   about twenty of them the build ends with "the request is invalid" and no place, though the check
#   passes. New workers go into apps/freemixd/workers.blood, which has one fork for all.
# Fails with a second copy of the reactor, above MEM_BUDGET_MIB (11264) at BLOOD_JOBS (8), or when
# MEM_ROOM (4) more forks in run_reactor and in serve_approved no longer build.
# Runs every check before it fails. Builds from scratch, twice.
# A build that is stopped because the MACHINE ran short of free memory (less than MEM_FLOOR_MIB, 1000, available:
# other jobs beside it) says nothing about the build: the script then ends with "NO VERDICT" and exit 75. Run it
# again when the machine has room; never count such a run as a failure or as a pass. A build that was already
# over its budget when it was stopped fails: then it is the build that filled the machine.
. tools/e2e/lib.sh
. tools/e2e/mem_lib.sh
need nm awk setsid
export BLOOD_JOBS="${BLOOD_JOBS:-8}"
budget="${MEM_BUDGET_MIB:-11264}"
floor="${MEM_FLOOR_MIB:-1000}"
# A store of its own. One for all slots of a machine let two guards remove each other's store: the build that lost its
# store ends with "an I/O fault".
db="$FM_WORK/guard.db"
failures=""
# no_verdict TAG: ends the script when the capped build named TAG was stopped for the machine's memory.
no_verdict() {
    # 137: the kernel killed it, for the same reason.
    grep -qE ' memory-cap | exit code=137 ' "$FM_WORK/result" || return 0
    held=$(sed -n 's/.*peak_rss_mib=\([0-9]*\).*/\1/p' "$FM_WORK/result")
    if [ "$held" -gt "$budget" ]; then
        rm -rf "$db" "$FM_WORK/room"
        fail "the $1 build stays within $budget MiB (stopped at $held MiB, when it had filled the machine)"
    fi
    [ -z "$failures" ] || fail "${failures#; }"
    echo "NO VERDICT: the machine ran short of free memory (under $floor MiB available) while the $1 build held $held MiB of its $budget MiB budget; run mem_daemon.sh again when the machine has room"
    rm -rf "$db" "$FM_WORK/room"
    exit 75
}
rm -rf "$db"
capped guard "${MEM_LIMIT_S:-600}" "$floor" blood build --dev --db "$db" freemixd_main.main -o "$FM_WORK/freemixd" >"$FM_WORK/result" || true
cat "$FM_WORK/result"
no_verdict guard
rm -rf "$db"
peak=$(sed -n 's/.*peak_rss_mib=\([0-9]*\).*/\1/p' "$FM_WORK/result")
if ! grep -q ' exit code=0 ' "$FM_WORK/result" || [ ! -x "$FM_WORK/freemixd" ]; then
    tail -n 5 "$FM_WORK/guard.log" >&2
    fail "the daemon builds (it had taken $peak MiB)"
fi
# Every check runs, so that one failure cannot hide another.
missed() { echo "MISS $1"; failures="$failures; $1"; }
if [ "$peak" -le "$budget" ]; then pass "the daemon build stays within $budget MiB (took $peak)"
else missed "the daemon build stays within $budget MiB (took $peak)"; fi
nm "$FM_WORK/freemixd" >"$FM_WORK/names"
for name in serve_listeners serve_web bound_server_turn; do
    copies=$(grep -cE '[.]'"$name"'_[0-9a-f]+[$]' "$FM_WORK/names" || true)
    if [ "$copies" -eq 1 ]; then pass "one copy of $name"; else missed "one copy of $name (found $copies)"; fi
done
if "$FM_WORK/freemixd" version >/dev/null; then pass "freemixd version"; else missed "freemixd version"; fi
# Room for more: the same daemon with empty forks added, in a copy.
room="${MEM_ROOM:-4}"
rm -rf "$FM_WORK/room"
mkdir -p "$FM_WORK/room"
tar -cf - --exclude=./dist --exclude='./.blood/db*' . | tar -xf - -C "$FM_WORK/room"
python3 -I - "$FM_WORK/room/apps/freemixd/main.blood" "$room" <<'EOF' || fail "the places for more forks are found in main.blood"
import re, sys
path, room = sys.argv[1], int(sys.argv[2])
text = open(path).read()
for where, task in (("serve_approved", "monitor"), ("run_reactor", "crew")):
    start = re.findall(r"\n( *)let %s = fork \{" % task, text)
    join = re.findall(r"\n *(?:if|match) std\.tasks\.Task\.join\(move %s\)" % task, text)
    if len(start) != 1 or len(join) != 1:
        sys.exit("%s: %d forks and %d joins of `%s`, expected one of each" % (where, len(start), len(join), task))
    pad = "\n" + start[0]
    more = "".join("%slet room_%s_%d = fork { }" % (pad, task, i) for i in range(room))
    ends = "".join("%slet _ = std.tasks.Task.join(move room_%s_%d)" % (pad, task, i) for i in range(room))
    text = text.replace("\n%slet %s = fork {" % (start[0], task), "%s\n%slet %s = fork {" % (more, start[0], task))
    text = text.replace(join[0], ends + join[0])
open(path, "w").write(text)
EOF
(cd "$FM_WORK/room" && capped room "${MEM_LIMIT_S:-600}" "$floor" blood build --dev --db "$db" freemixd_main.main -o "$FM_WORK/freemixd-room") >"$FM_WORK/result" || true
cat "$FM_WORK/result"
no_verdict room
rm -rf "$db" "$FM_WORK/room"
if grep -q ' exit code=0 ' "$FM_WORK/result" && [ -x "$FM_WORK/freemixd-room" ]; then pass "room for $room more forks in run_reactor and in serve_approved"
else
    tail -n 3 "$FM_WORK/room.log" >&2
    missed "room for $room more forks in run_reactor and in serve_approved"
fi
rm -f "$FM_WORK/freemixd-room"
[ -z "$failures" ] || fail "${failures#; }"
