#!/bin/sh
# What one command costs, by the size of the project and the length of the journal. The time of the bare sync
# on the same disk is printed beside it. Needs the built freemix-journal-probe.
#   COST_CASES="INPUTS:RECORDS:COMMITS ..."   COST_BIN=another probe
. tools/e2e/lib.sh
need python3
bin=${COST_BIN:-$FM_BIN/freemix-journal-probe}
[ -x "$bin" ] || fail "no probe at $bin"
echo "machine: $(nproc) cpus, work on $(df --output=fstype "$FM_WORK" | tail -1), load $(cut -d' ' -f1-3 /proc/loadavg)"
python3 - "$FM_WORK/sync" <<'P'
import os, sys, time
f, t = os.open(sys.argv[1], os.O_CREAT | os.O_WRONLY), []
for _ in range(200):
    a = time.monotonic(); os.write(f, b"x" * 1500); os.fsync(f); t.append(time.monotonic() - a)
t.sort(); print("write and sync of 1500 bytes: p50 %d us, p99 %d us" % (t[100] * 1e6, t[198] * 1e6))
P
for case in ${COST_CASES:-10:100:200 100:100:200 250:100:200 10:1000:50 10:10000:10}; do
    set -- $(echo "$case" | tr : ' ')
    d="$FM_WORK/c$1-$2.freemix"
    rm -rf "$d"; mkdir "$d"
    timeout --foreground 300 "$bin" cost "$d" "$1" "$2" "$3" || fail "cost $case"
done
pass "commit_cost"
