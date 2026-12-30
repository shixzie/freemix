#!/bin/sh
# Cues over the control session of a real daemon (RC-017): what a GO would do, GO, hold, a kill -9 while on hold,
# release; then the steps that select Preview, take an overlay off and fade to black. The project, its journal and the processes are real; the video sources are generated.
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

# Select Preview, overlay off and Fade to Black as steps: another show, each GO compared with what its preview said.
echo "  a show whose cues select Preview, take an overlay off and fade to black"
BUNDLE="$FM_WORK/steps.freemix"
"$FM_BIN/freemix-cli" new "$BUNDLE" >/dev/null
python3 - "$BUNDLE/project.json" <<'P'
import json, sys
w = json.load(open(sys.argv[1]))
fixed = lambda n: {"Fixed": {"input": {"value": n}}}
black = lambda on: {"FadeToBlack": {"active": on, "duration_frames": 10}}
w["project"]["cue_lists"] = [{"id": 1, "name": "Steps", "cues": [
    {"id": 1, "name": "Dark", "actions": [{"Overlay": {"channel": 2, "input": fixed(4)}}, {"Preview": {"input": fixed(3)}}, {"Delay": {"millis": 4000}},
        {"OverlayOff": {"channel": 2}}, black(True)]},
    {"id": 2, "name": "Light", "actions": [{"Preview": {"input": fixed(2)}}, "Cut", black(False)]},
    {"id": 3, "name": "Refused", "actions": [{"Preview": {"input": fixed(4)}}, {"OverlayOff": {"channel": 2}}, black(True), {"Preview": {"input": fixed(2)}}]},
    {"id": 4, "name": "Still", "actions": [{"AudioMute": {"input": fixed(1), "muted": False}}]}]}]
json.dump(w, open(sys.argv[1], "w"))
P
start_daemon
# A new project has input 3 on Preview already, so cue 1 also shows that this refuses nothing.
# picture now: the show as it is, from the preview of a cue that changes nothing in it.
picture() { remote cue preview 1 4 | sed -n "s/^  $1: *//p" | sed 's/ standby=.*//'; }
fire() { # CUE: its GO ends where the preview says. The preview stays in OUT.
    OUT=$(remote cue preview 1 "$1") || fail "preview of cue $1: $OUT"
    echo "$OUT" | sed 's/^/  /'
    WANT=$(echo "$OUT" | sed -n 's/^  end: *//p' | sed 's/ standby=.*//')
    remote cue go 1 "$1" >/dev/null || fail "GO of cue $1"
}
arrived() { # NAME: within 10 seconds the show is what the preview said
    tries=0
    until GOT=$(picture now) && [ -n "$WANT" ] && [ "$GOT" = "$WANT" ]; do
        tries=$((tries + 1))
        [ "$tries" -lt 40 ] || fail "$1: the preview said $WANT, the show has $GOT"
        sleep 0.25
    done
    pass "$1: $GOT"
}
fire 1
has "the preview names the selection" "$OUT" "step 1: preview input:3"
has "the preview names the overlay that goes" "$OUT" "step 3: overlay-off channel:2"
has "the preview names the fade" "$OUT" "step 4: to-black"
sleep 1
has "before its delay is over the overlay is on and Program is not black" "$(picture now)." "preview=input:3 program=input:1 overlay2=input:4."
arrived "the overlay is off, Preview selected and Program black"
[ "$WANT" = "preview=input:3 program=input:1 black" ] || fail "the end of cue 1: $WANT"
fire 2
arrived "one GO selects, cuts and comes back from black"
has "input 2 is on Program" "$GOT." "program=input:2."
OUT=$(remote cue preview 1 3)
has "a step that cannot run is named before the GO" "$OUT" "refused=preview_equals_program"
if remote cue go 1 3 >"$FM_WORK/out" 2>&1; then fail "a cue put the input that is on Program on Preview"; fi
[ "$(picture now)" = "$GOT" ] || fail "a refused GO changed the show: $(picture now)"
pass "a refused GO selects and fades nothing"

TOKEN="$ADMIN"
remote shortcut add 1 Dark do preview:4 to-black:5 >/dev/null || fail "save a shortcut that selects and fades"
remote shortcut add 2 Light do take:preview from-black:5 >/dev/null || fail "save a shortcut that takes and comes back"
remote shortcut add 3 Clear do overlay-off:2 >/dev/null || fail "save a shortcut that takes an overlay off"
TOKEN="$OPERATOR"
remote shortcut run 1 >/dev/null || fail "run the shortcut that fades"
WANT="preview=input:4 program=input:2 black"
arrived "a shortcut selects and fades to black"
remote shortcut run 2 >/dev/null || fail "run the shortcut that comes back"
WANT="preview=input:2 program=input:4"
arrived "a shortcut takes and comes back from black"
remote shortcut run 3 >/dev/null || fail "run the shortcut that takes off an overlay that is off already"
[ "$(picture now)" = "$WANT" ] || fail "taking off an overlay that is off changed the show: $(picture now)"
pass "a shortcut that takes off an overlay that is off already changes nothing and is no refusal"
stop_daemon TERM
no_secrets "no token on disk"
echo "PASS schedule_cues"
