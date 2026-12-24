#!/bin/sh
# Cues over the control session of a real daemon (RC-017): what a GO would do, GO, hold, a kill -9 while on hold,
# release. The project, its journal and the processes are real; the video sources are generated.
. tools/e2e/lib.sh
need python3 curl
need_binary freemixd
need_binary freemix-cli
make_tokens
pick_ports
remote() { FREEMIX_CONTROL_TOKEN="$TOKEN" "$FM_BIN/freemix-cli" remote "$CONTROL" "$@"; }
left() { remote cues 1 | grep -o ' waiting=[^ ]*' || true; }
has() { case "$2" in *"$3"*) pass "$1" ;; *) fail "$1: $2" ;; esac; }

"$FM_BIN/freemix-cli" new "$BUNDLE" >/dev/null
python3 - "$BUNDLE/project.json" <<'P'
import json, sys
w = json.load(open(sys.argv[1]))
fixed = lambda n: {"Fixed": {"input": {"value": n}}}
w["project"]["cue_lists"] = [{"id": 1, "name": "Show", "cues": [
    {"id": 1, "name": "Open", "actions": [{"Overlay": {"channel": 1, "input": fixed(3)}}, {"Delay": {"millis": 4000}}, {"Take": {"input": fixed(4)}}]},
    {"id": 2, "name": "Next", "actions": [{"Take": {"input": fixed(2)}}]}]}]
json.dump(w, open(sys.argv[1], "w"))
P
start_daemon
TOKEN="$VIEWER"
OUT=$(remote cue preview 1) || fail "a viewer previews a GO: $OUT"
echo "$OUT" | sed 's/^/  /'
has "the preview lists the overlay now" "$OUT" "+0 frames: list 1 cue 1 step 0: overlay input:3"
has "and the take after its delay" "$OUT" "step 2: take input:4"
has "Program at the end" "$OUT" "end:   preview=input:1 program=input:4"
if remote cue go 1 >"$FM_WORK/out" 2>&1; then fail "a viewer fired a cue"; fi
if remote cue hold 1 >"$FM_WORK/out" 2>&1; then fail "a viewer held a cue"; fi
pass "a viewer may look, not fire or hold"
TOKEN="$OPERATOR"
BEFORE=$(remote cues 1)
has "nothing has run yet" "$BEFORE" "standby=1"
remote cue go 1 >/dev/null || fail "GO"
sleep 1
remote cue hold 1 >/dev/null || fail "hold"
HELD=$(left)
echo "  on hold:$HELD"
[ -n "$HELD" ] || fail "no timer is on hold"
sleep 5
[ "$(left)" = "$HELD" ] || fail "the time left moved while on hold: $(left)"
pass "five seconds on hold cost no time"
stop_daemon KILL
start_daemon
[ "$(left)" = "$HELD" ] || fail "the time left changed over kill -9: $(left)"
pass "kill -9 on hold keeps the time left"
remote cue release 1 >/dev/null || fail "release"
sleep 4
AFTER=$(remote cues 1)
has "after the release the cue ends and the next one is on standby" "$AFTER" "standby=2"
OUT=$(remote cue preview 1 | grep 'now:')
has "its take is on Program" "$OUT" "program=input:4"
stop_daemon TERM
no_secrets "no token on disk"
echo "PASS schedule_cues"
