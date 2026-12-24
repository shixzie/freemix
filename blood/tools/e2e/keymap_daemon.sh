#!/bin/sh
# Keys of a console (RC-004) from the key file to a real daemon, three rounds:
# edited with the command line and an agent, pressed through Studio's session.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
need_binary freemixd
KEYS="$FM_WORK/keymap.json"
OUT="$FM_WORK/out.txt"
ERR="$FM_WORK/err.txt"

keys() { "$FM_BIN/freemix-cli" keymap "$KEYS" "$@" >"$OUT" 2>"$ERR" </dev/null || { cat "$ERR" >&2; fail "keymap $1"; }; }

# press TOKEN WORDS...: leaves the exit code in CODE.
press() {
    CODE=0
    who=$1
    shift
    FREEMIX_CONTROL_TOKEN="$who" "$FM_BIN/freemix-cli" keymap "$KEYS" press --control "$CONTROL" "$@" >"$OUT" 2>"$ERR" </dev/null || CODE=$?
}

agent() {
    CODE=0
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" agent call "$1" "$2" --control "$CONTROL" --keymap "$KEYS" >"$FM_WORK/answer.json" 2>"$ERR" </dev/null || CODE=$?
}

# stands NAME PROGRAM PREVIEW: what a second client reads from the daemon.
stands() {
    agent show.get '{}'
    [ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "show.get"; }
    check "$1" "$FM_WORK/answer.json" "d['desiredProgram'] == '$2' and d['desiredPreview'] == '$3'"
}

good() { [ "$CODE" -eq 0 ] || { cat "$OUT" "$ERR" >&2; fail "$1 (exit $CODE)"; }; }

round=1
while [ "$round" -le 3 ]; do
    rm -rf "$BUNDLE" "$KEYS"
    pick_ports
    make_tokens
    start_daemon
    keys set Primary+K "take 3" name=Host
    keys set F9 cut
    keys set F9 "fade 3 4" page=mixer
    keys set "G 2" "preview 2"
    keys set WheelUp "take pointed" --tile
    keys set F7 "take selected"
    keys set F6 "level =-6 master"
    keys set F5 "level -1 master"
    if "$FM_BIN/freemix-cli" keymap "$KEYS" set G cut >/dev/null 2>&1; then fail "a key that hides a sequence was saved"; fi

    press "$OPERATOR" Primary+K
    good "a take"
    agent show.get '{}'
    before=$(field "$FM_WORK/answer.json" 'd["desiredPreview"]')
    stands "round $round: a take cuts to its input" 3 "$before"
    # Four keys at once: each has to see what the one before it did.
    press "$OPERATOR" "G 2" F9 Primary+K F9
    good "a burst of keys"
    stands "round $round: a burst runs in order" 2 3
    press "$OPERATOR" page=mixer F9
    good "the key of a page"
    sleep 1
    agent show.get '{}'
    check "round $round: the key of a page goes first there" "$FM_WORK/answer.json" 'd["desiredProgram"] == "4"'
    press "$OPERATOR" pointed=1 WheelUp
    good "the wheel on a tile"
    agent show.get '{}'
    check "round $round: the wheel takes the input under the pointer" "$FM_WORK/answer.json" 'd["desiredProgram"] == "1"'
    press "$OPERATOR" F7
    [ "$CODE" -eq 1 ] || fail "a key without its input exits 1 (got $CODE)"
    grep -q 'not sent' "$ERR" || fail "a refused key says so"
    press "$VIEWER" Primary+K
    [ "$CODE" -eq 1 ] || fail "a viewer's key is refused (got $CODE)"
    agent show.get '{}'
    check "round $round: a viewer's key and one without its input change nothing" "$FM_WORK/answer.json" 'd["desiredProgram"] == "1"'
    press "$ADMIN" F6 F5 F5
    good "level keys"
    agent mixer.get '{}'
    [ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "mixer.get"; }
    check "round $round: level steps add up" "$FM_WORK/answer.json" '"-8000" in str(d)'

    agent keys.test '{"does":"take 3"}'
    check "round $round: an agent's test sends nothing" "$FM_WORK/answer.json" 'd["sends"] is True'
    agent keys.list '{}'
    check "round $round: an agent reads the same keys" "$FM_WORK/answer.json" 'len(d["keys"]) == 8 and d["conflicts"] == []'
    agent keys.set '{"version":"x","keys":"F8","does":"cut"}'
    [ "$CODE" -eq 1 ] || fail "an agent without the grant cannot edit (got $CODE)"
    stop_daemon TERM
    [ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly (got $STOPPED)"
    no_secrets "round $round: no token in any file"
    echo "PASS keymap_daemon round $round"
    round=$((round + 1))
done
