#!/bin/sh
# The agent commands of freemix-cli as separate processes against the real daemon.
. tools/e2e/lib.sh
need curl python3 ps
need_binary freemix-cli
pick_ports
make_tokens
OUT="$FM_WORK/out.json"
ERR="$FM_WORK/err.json"

# agent ARGS...: leaves the exit code in CODE and the answers in $OUT and $ERR.
agent() {
    CODE=0
    FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" "$@" >"$OUT" 2>"$ERR" </dev/null || CODE=$?
}

agent agent search show.get
[ "$CODE" -eq 0 ] || fail "search needs no daemon (exit $CODE)"
check "search finds a method offline" "$OUT" '[i["path"] for i in d["items"]] == ["show.get"] and "disabled" not in d["items"][0] and d["items"][0]["signature"].startswith("tools.show.get(")'
agent agent search switcher.preview
check "search hides ungranted writes" "$OUT" 'd["items"] == [] and d["remaining"] == 0 and d["next"] is None'
agent agent search switcher.preview --all --schema
check "search --all shows the guards of a write" "$OUT" \
    '"switch" in d["items"][0]["disabled"] and d["items"][0]["schema"]["write"] is True and {"project", "log", "revision"} <= set(d["items"][0]["schema"]["input"]["required"]) and "retryKey" in d["items"][0]["schema"]["input"]["properties"]'

agent agent call show.get '{}'
[ "$CODE" -eq 2 ] || fail "a call without an endpoint exits 2 (got $CODE)"
check "a call without an endpoint is a usage error" "$ERR" 'd["code"] == "usage"'
agent agent call show.get '{}' --control "$CONTROL"
[ "$CODE" -eq 1 ] || fail "an absent daemon exits 1 (got $CODE)"
check "an absent daemon is a retryable error" "$ERR" 'd["code"] == "unavailable" and d["retryable"] is True and d["unknown"] is False'

need_binary freemixd
start_daemon

agent agent call show.get '{}' --control "$CONTROL"
[ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "show.get (exit $CODE)"; }
check "show.get answers with its identity" "$OUT" 'd["method"] == "show.get" and d["project"] and d["log"] and d["revision"].isdigit() and int(d["inputCount"]) >= 2'

agent code --control "$CONTROL" --eval '
const show = await tools.show.get({});
const { items } = await tools.inputs.list({ limit: 64 });
return { revision: show.revision, preview: show.desiredPreview, ids: items.map(i => i.id),
    spare: items.filter(i => i.id !== show.desiredPreview && i.id !== show.desiredProgram).map(i => i.id) };'
[ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "Code Mode (exit $CODE)"; }
check "Code Mode combines two calls" "$OUT" \
    'int(d["calls"]) == 2 and d["completed"] == [] and d["result"]["revision"].isdigit() and len(d["result"]["spare"]) >= 1'
target=$(field "$OUT" 'd["result"]["spare"][0]')

agent agent call show.get '{}' --control "$CONTROL"
project=$(field "$OUT" 'd["project"]')
log=$(field "$OUT" 'd["log"]')
revision=$(field "$OUT" 'd["revision"]')
args="{\"input\":\"$target\",\"project\":\"$project\",\"log\":\"$log\",\"revision\":\"$revision\",\"retryKey\":\"smoke-take-1\"}"

agent agent call switcher.preview "$args" --control "$CONTROL"
[ "$CODE" -eq 1 ] || fail "a write without a grant exits 1 (got $CODE)"
check "a write without a grant is refused" "$ERR" 'd["code"] == "grant_required" and d["unknown"] is False'
agent agent call show.get '{}' --control "$CONTROL"
check "the refused write changed nothing" "$OUT" "d['revision'] == '$revision' and d['desiredPreview'] != '$target'"

agent agent call switcher.preview "$args" --control "$CONTROL" --project "$project" --grant switch
[ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "a granted write (exit $CODE)"; }
check "a granted write returns a receipt" "$OUT" \
    "d['accepted'] is True and d['retryKey'] == 'smoke-take-1' and int(d['revision']) == int('$revision') + 1"
cp "$OUT" "$FM_WORK/receipt.json"
agent agent call switcher.preview "$args" --control "$CONTROL" --project "$project" --grant switch
[ "$CODE" -eq 0 ] || { cat "$ERR" >&2; fail "the identical retry (exit $CODE)"; }
cmp -s "$OUT" "$FM_WORK/receipt.json" || fail "the identical retry returns the same receipt"
pass "the identical retry returns the same receipt"
agent agent call show.get '{}' --control "$CONTROL"
check "the change was applied exactly once" "$OUT" "int(d['revision']) == int('$revision') + 1 and d['desiredPreview'] == '$target'"

stale=$(printf '%s' "$args" | sed 's/smoke-take-1/smoke-take-2/')
agent agent call switcher.preview "$stale" --control "$CONTROL" --project "$project" --grant switch
[ "$CODE" -eq 1 ] || fail "a new write at an old revision exits 1 (got $CODE)"
check "a new write at an old revision conflicts" "$ERR" 'd["code"] == "revision_conflict" and d["retryable"] is False'

stop_daemon TERM
[ "$STOPPED" -eq 0 ] || fail "the daemon stops cleanly after agents (got $STOPPED)"
pass "the daemon stops cleanly after agents"
no_secrets "no token reaches an answer or a log"
