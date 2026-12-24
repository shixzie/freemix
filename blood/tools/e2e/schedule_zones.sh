#!/bin/sh
# Time zone files that change on disk while the daemon runs (SW-013, OR-015): the daemon reports them, changes
# nothing by itself, and takes the new rules on `clock refresh`, which outlive a crash and the files.
# Everything is real but the video sources. A private TZDIR stands in for the system's zone files.
. tools/e2e/lib.sh
need python3 curl
need_binary freemixd
need_binary freemix-cli
make_tokens
pick_ports
[ -f /usr/share/zoneinfo/Europe/Madrid ] || fail "this machine has no zone files"
TZDIR="$FM_WORK/zones"
export TZDIR
mkdir -p "$TZDIR/Europe"
cp -L /usr/share/zoneinfo/Europe/Madrid "$TZDIR/Europe/Madrid"

remote() { FREEMIX_CONTROL_TOKEN="$ADMIN" "$FM_BIN/freemix-cli" remote "$CONTROL" "$@"; }
# The next start in UTC, and whether the daemon reports changed files.
next_start() { remote playlist list --json >"$FM_WORK/list" && field "$FM_WORK/list" 'd["playlist"]["times"]["next"]["utc_ms"]'; }
utc_ms() { python3 -c 'import sys,datetime as t; print(int(t.datetime.fromisoformat(sys.argv[1]).timestamp()*1000))' "$1"; }
expect() { [ "$2" = "$3" ] || fail "$1: $2 instead of $3"; pass "$1"; }
reported() { remote clock zones >"$FM_WORK/zones.out" || { echo "refused"; return; }; grep -c "zone Europe/Madrid has new rules: 1 clocks and 1 playlist starts" "$FM_WORK/zones.out" || true; }

"$FM_BIN/freemix-cli" new "$BUNDLE" >/dev/null
start_daemon
remote clock add day Madrid zone=Europe/Madrid >/dev/null || fail "a clock in a zone"
remote playlist set off 1:1:300 >/dev/null || fail "a playlist"
remote playlist times set 2027-07-01T20:00:00,Europe/Madrid >/dev/null || fail "a timed start"
SUMMER=$(utc_ms 2027-07-01T18:00:00+00:00)
WINTER=$(utc_ms 2027-07-01T19:00:00+00:00)
expect "20:00 in Madrid in July is 18:00 UTC by the first file" "$(next_start)" "$SUMMER"
expect "an unchanged file is not reported" "$(reported)" 0

# Spain gives up daylight saving: the same zone, with the rules that Algeria has.
cp -L /usr/share/zoneinfo/Africa/Algiers "$TZDIR/Europe/Madrid.new"
mv "$TZDIR/Europe/Madrid.new" "$TZDIR/Europe/Madrid"
sleep 1.2
expect "the running daemon reports the new file" "$(reported)" 1
FREEMIX_CONTROL_TOKEN="$ADMIN" "$FM_BIN/freemix-cli" agent call clocks.list '{"check_zones":true}' --control "$CONTROL" >"$FM_WORK/agent" || fail "the agent's clocks.list with check_zones"
expect "and so does the agent's method" "$(grep -c 'Europe/Madrid' "$FM_WORK/agent")" 1
if FREEMIX_CONTROL_TOKEN="$VIEWER" "$FM_BIN/freemix-cli" remote "$CONTROL" clock zones >/dev/null 2>&1; then fail "a viewer had the files read again"; fi
pass "a viewer cannot have the files read again"
expect "the show keeps its rules until someone decides" "$(next_start)" "$SUMMER"

# Files that cannot be used say nothing and change nothing.
cp "$TZDIR/Europe/Madrid" "$FM_WORK/good"
head -c 40 "$FM_WORK/good" >"$TZDIR/Europe/Madrid"
sleep 1.2
remote clock zones >/dev/null 2>&1 || true
if remote clock refresh Europe/Madrid >"$FM_WORK/out" 2>&1; then fail "a broken zone file was taken"; fi
expect "a file cut short changes nothing" "$(next_start)" "$SUMMER"
cp "$FM_WORK/good" "$TZDIR/Europe/Madrid"
sleep 1.2

remote clock refresh Europe/Madrid >/dev/null || fail "clock refresh"
expect "a refresh moves the start to 19:00 UTC" "$(next_start)" "$WINTER"
sleep 1.2
expect "and then there is nothing left to report" "$(reported)" 0

stop_daemon KILL
rm -r "$TZDIR"
start_daemon
expect "after kill -9, without any zone files, the show still has the new rules" "$(next_start)" "$WINTER"
stop_daemon KILL
mkdir -p "$TZDIR/Europe"
cp -L /usr/share/zoneinfo/Europe/Madrid "$TZDIR/Europe/Madrid"
start_daemon
expect "a file that changed while the daemon was down is reported at its start" "$(reported)" 1
stop_daemon TERM
no_secrets "no token on disk"
echo "PASS schedule_zones"
