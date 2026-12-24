#!/bin/sh
# The real daemon: start, serve, change the show, stop cleanly, recover.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemixd
pick_ports
make_tokens

"$FM_BIN/freemixd" help >"$FM_WORK/help.txt" || fail "daemon help"
grep -q -- '--control-listen' "$FM_WORK/help.txt" || fail "daemon help"
pass "daemon help"

code=0
"$FM_BIN/freemixd" serve "$FM_WORK/not-a-bundle" --sim --port "$HTTP_PORT" >/dev/null 2>"$FM_WORK/usage.txt" || code=$?
[ "$code" -eq 2 ] || fail "a bad launch exits 2 (got $code)"
[ ! -e "$FM_WORK/not-a-bundle" ] || fail "a bad launch creates nothing"
pass "a bad launch exits 2 and creates nothing"

start_daemon
pass "daemon becomes ready on a new bundle"
[ -f "$BUNDLE/project.json" ] || fail "the bundle has a manifest"
check "HTTP status describes the show" "$FM_WORK/body" 'd["revision"] >= 0 and len(d["inputs"]) >= 2 and d["frame_rate_den"] > 0'

status=$(api "not-a-token" GET /api/status)
[ "$status" = 401 ] || fail "a wrong token is refused (got $status)"
pass "a wrong token is refused"

[ "$(api "$VIEWER" GET /api/status)" = 200 ] || fail "status before the change"
before=$(field "$FM_WORK/body" 'd["revision"]')
target=$(field "$FM_WORK/body" '[i["id"] for i in d["inputs"] if i["id"] not in (d["desired_program"], d["desired_preview"])][0]')

status=$(api "$VIEWER" POST /api/switch/preview "{\"input\": $target}")
case "$status" in 401|403) pass "a viewer cannot change the show" ;; *) fail "a viewer cannot change the show (got $status)" ;; esac

status=$(api "$OPERATOR" POST /api/switch/preview "{\"input\": $target, \"idempotency_key\": \"smoke-1\"}")
[ "$status" = 200 ] || fail "an operator selects a preview (got $status)"
check "an operator selects a preview" "$FM_WORK/body" "d['accepted'] is True and d['revision'] == $before + 1"
[ "$(api "$VIEWER" GET /api/status)" = 200 ] || fail "status after the change"
check "status shows the change" "$FM_WORK/body" "d['revision'] == $before + 1 and d['desired_preview'] == $target"

stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "SIGTERM exits 0 (got $STOPPED)"
grep -q "graceful shutdown complete at revision $((before + 1))" "$LOG" || fail "shutdown reports the saved revision"
pass "SIGTERM exits 0 and saves the revision"

start_daemon
check "a restart recovers the revision and the change" "$FM_WORK/body" "d['revision'] == $before + 1 and d['desired_preview'] == $target"
stop_daemon INT
[ "$STOPPED" -eq 0 ] || fail "SIGINT exits 0 (got $STOPPED)"
pass "SIGINT exits 0"
no_secrets "no token reaches the log or the bundle"
