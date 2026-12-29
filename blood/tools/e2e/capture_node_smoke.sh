#!/bin/sh
# The capture node runs on a host without AppKit and refuses its macOS-only mode.
. tools/e2e/lib.sh
need_binary freemix-capture-node
NODE="$FM_BIN/freemix-capture-node"

"$NODE" help >"$FM_WORK/help.txt" </dev/null || fail "capture node help"
grep -q 'BROWSER HELPER' "$FM_WORK/help.txt" || fail "capture node help"
pass "capture node help"

code=0
"$NODE" no-such-command >/dev/null 2>"$FM_WORK/usage.txt" </dev/null || code=$?
[ "$code" -eq 2 ] || fail "an unknown command exits 2 (got $code)"
pass "an unknown command exits 2"

if [ "$(uname -s)" = Linux ]; then
    # WebKit exists only on macOS. The helper argument must end at once.
    code=0
    timeout --foreground 10 "$NODE" --freemix-browser-protocol=1 >/dev/null 2>"$FM_WORK/helper.txt" </dev/null || code=$?
    [ "$code" -eq 2 ] || fail "the browser helper is refused off macOS (got $code)"
    pass "the browser helper is refused off macOS"
fi
