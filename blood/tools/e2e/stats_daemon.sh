#!/bin/sh
# Statistics, alert rules, the signed webhook and the support bundle of the real daemon on this machine's kernel.
. tools/e2e/lib.sh
# What a sample may cost, in microseconds. The optimised daemon needs about 930 for one, a development build on a busy machine 2,300
# to 2,600. One sample in five also reads the whole process table (CHILD_SCAN_NS): 15,000 optimised, up to 35,000 otherwise, and
# more on a machine with more processes. The limits are about ten times what the optimised daemon needs. With 1 each must fail.
STATS_COST_LIMIT_US="${STATS_COST_LIMIT_US:-9000}"
STATS_SCAN_LIMIT_US="${STATS_SCAN_LIMIT_US:-150000}"
need curl python3 openssl setpriv
need_binary freemixd
need_binary freemix-cli
STORE=/etc/ssl/certs/ca-certificates.crt
# The webhook speaks only HTTPS and trusts only the system's list of roots. So a root of our own covers that list, in a
# private mount that nobody else sees. There are two ways to it:
# - A user namespace, if the kernel gives an ordinary user one (Ubuntu's AppArmor does not).
# - FM_E2E_SUDO_MOUNT=1: `sudo -n` makes the mount in a new mount namespace and gives its rights up. This script then runs
#   once more in there, as the user who called it. The namespace and its mount end with its last process.
# With neither the receiver is refused, and the script judges the rest and ends with NEEDS.
TRUSTED=""
inside() { # The second run, beside this one, which only waits and passes on that it is told to end.
    set --
    for name in PATH HOME LANG TMPDIR XDG_RUNTIME_DIR XDG_STATE_HOME FM_BIN FM_WORK STATS_COST_LIMIT_US STATS_SCAN_LIMIT_US STATS_STALL_S; do
        eval "[ -z \"\${$name:-}\" ] || set -- \"\$@\" \"$name=\$$name\""
    done
    SECOND=""
    trap 'code=$?; trap - EXIT; if [ -n "$SECOND" ]; then : >"$FM_WORK/inside.stop"; kill -TERM "$(cat "$FM_WORK/inside.pid")" 2>/dev/null || true; wait "$SECOND" || true; fi; exit "$code"' EXIT
    sudo -n unshare --mount sh -c '
        mount --bind "$1" "$2" || exit 1
        user=$3 group=$4; shift 4
        exec setpriv --reuid "$user" --regid "$group" --init-groups --inh-caps=-all --no-new-privs env -i "$@"' \
        sh "$FM_WORK/ca.pem" "$STORE" "$(id -u)" "$(id -g)" "$@" STATS_OUTSIDE=$$ sh tools/e2e/stats_daemon.sh &
    SECOND=$!
    code=0
    wait "$SECOND" || code=$?
    SECOND=""
    exit "$code"
}
if [ -n "${STATS_OUTSIDE:-}" ]; then
    echo $$ >"$FM_WORK/inside.pid"
    [ ! -e "$FM_WORK/inside.stop" ] || exit 143
    [ "$(id -u)" != 0 ] || fail "sudo is for the mount alone, and this runs as root"
    cmp -s "$FM_WORK/ca.pem" "$STORE" || fail "the private mount is not there"
    TRUSTED=here
    # If the first run is killed, this one ends too.
    (setpriv --pdeathsig KILL tail --pid="$STATS_OUTSIDE" -f /dev/null; kill -TERM $$) >/dev/null 2>&1 &
    WATCH=$!
    trap 'code=$?; kill "$WATCH" 2>/dev/null || true; (exit "$code") && cleanup || cleanup' EXIT
else
    openssl req -x509 -newkey rsa:2048 -nodes -days 2 -subj "/CN=e2e root" -keyout "$FM_WORK/ca.key" -out "$FM_WORK/ca.pem" \
        -addext basicConstraints=critical,CA:TRUE -addext keyUsage=critical,keyCertSign 2>/dev/null || fail "making a root"
    openssl req -newkey rsa:2048 -nodes -subj "/CN=localhost" -keyout "$FM_WORK/hook.key" -out "$FM_WORK/hook.csr" 2>/dev/null
    printf 'subjectAltName=DNS:localhost\nbasicConstraints=critical,CA:FALSE\nextendedKeyUsage=serverAuth\nkeyUsage=critical,digitalSignature\n' >"$FM_WORK/ext"
    openssl x509 -req -in "$FM_WORK/hook.csr" -CA "$FM_WORK/ca.pem" -CAkey "$FM_WORK/ca.key" -CAcreateserial -days 2 -extfile "$FM_WORK/ext" -out "$FM_WORK/hook.pem" 2>/dev/null || fail "signing the receiver"
    if [ ! -f "$STORE" ]; then
        echo "no $STORE here"
    elif unshare -rm mount --bind "$FM_WORK/ca.pem" "$STORE" 2>"$FM_WORK/unshare.err"; then
        TRUSTED=own
    elif [ "${FM_E2E_SUDO_MOUNT:-}" != 1 ]; then
        echo "no private mount over $STORE here: $(cat "$FM_WORK/unshare.err")"
    elif sudo -n unshare --mount mount --bind "$FM_WORK/ca.pem" "$STORE" 2>"$FM_WORK/unshare.err"; then
        inside
    else
        echo "no private mount over $STORE with sudo -n either: $(cat "$FM_WORK/unshare.err")"
    fi
fi

pick_ports
make_tokens
HOOK_PORT=$(python3 -c 'import socket; s=socket.socket(); s.bind(("127.0.0.1",0)); print(s.getsockname()[1])')
FM_HOOK_SECRET="hook-$(random_token)"
export FM_HOOK_SECRET
OUT="$FM_WORK/out.json"
HEARD="$FM_WORK/heard.jsonl"
RULES="$FM_WORK/station/alerts.json"
mkdir -p "$FM_WORK/station"

setpriv --pdeathsig KILL python3 tools/e2e/stats_receiver.py "$HOOK_PORT" "$FM_WORK/hook.pem" "$FM_WORK/hook.key" "$HEARD" &
GUARD=$!
printf '{"version":1,"webhook":{"url":"https://localhost:%s/alerts","secret_env":"FREEMIXD_ALERT_HOOK","allow_private":true}}\n' "$HOOK_PORT" >"$RULES"

# Runs its arguments in place of this shell, where the root is trusted if it can be. They end if this script is killed.
with_root() {
    set -- setpriv --pdeathsig KILL "$@"
    [ "$TRUSTED" = own ] || exec "$@"
    exec unshare -rm sh -c 'mount --bind "$1" "$2"; shift 2; exec "$@"' sh "$FM_WORK/ca.pem" "$STORE" "$@"
}
run_daemon() {
    mkdir -p "$FM_WORK/home"
    (
        export HOME="$FM_WORK/home" FREEMIX_OPERATOR_TOKEN="$OPERATOR" FREEMIX_VIEWER_TOKEN="$VIEWER" FREEMIX_ADMIN_TOKEN="$ADMIN" FREEMIXD_ALERT_HOOK="$FM_HOOK_SECRET"
        with_root "$FM_BIN/freemixd" serve "$BUNDLE" --sim --port "$HTTP_PORT" --control-listen "$CONTROL" --alerts "$RULES"
    ) >>"$LOG" 2>&1 &
    DAEMON=$!
    tries=0
    while [ "$(api "$VIEWER" GET /api/status)" != 200 ]; do
        tries=$((tries + 1))
        [ "$tries" -lt 100 ] || fail "the daemon did not start"
        kill -0 "$DAEMON" 2>/dev/null || fail "the daemon ended before it was ready"
        sleep 0.2
    done
    echo "$(cat "/proc/$DAEMON/comm") runs as $(ps -o user= -p "$DAEMON"), $(grep -E '^(Uid|CapEff|NoNewPrivs)' "/proc/$DAEMON/status" | tr -s '\t\n' '  ')"
}
end_daemon() { kill -TERM "$DAEMON"; wait "$DAEMON" || true; DAEMON=""; }
cli() { FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" remote "$CONTROL" "$@" --json >"$OUT" 2>"$FM_WORK/err" || fail "remote $1: $(cat "$FM_WORK/err")"; }
heard() { # EXPRESSION over `rows`, waiting up to 20 s
    tries=0
    until [ -s "$HEARD" ] && python3 -c 'import json,sys; rows=[json.loads(l) for l in open(sys.argv[1])]; sys.exit(0 if eval(sys.argv[2]) else 1)' "$HEARD" "$1"; do
        tries=$((tries + 1)); [ "$tries" -lt 100 ] || return 1; sleep 0.2
    done
}
alerts_say() { # EXPRESSION over `d`, what `alerts` answers, waiting up to 20 s. The check after it judges the last answer.
    tries=0
    cli alerts
    until python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); sys.exit(0 if eval(sys.argv[2]) else 1)' "$OUT" "$1" || [ "$tries" -ge 100 ]; do
        tries=$((tries + 1)); sleep 0.2; cli alerts
    done
}

run_daemon
sleep 8
cli stats
check "the counters are this machine's, and none that is missing reads zero" "$OUT" '(lambda r: r["memory.total"]["value"] == int(open("/proc/meminfo").read().split()[1]) * 1024 and r["memory.resident"]["value"] > 1000000 and all((x.get("value") is None) != (x.get("missing") is None) for x in d["rows"]))({x["metric"]: x for x in d["rows"]})'
check "GPU load is a measured percentage or unavailable" "$OUT" '(lambda g: g["unit"] == "permille" and (g.get("missing") in ("no_reader", "not_exposed", "garbled") if g.get("value") is None else g["value"] in range(0, 1001, 10)))(next(x for x in d["rows"] if x["metric"] == "gpu.busy"))'
check "the idle sink table has no hardware encoder jobs and cannot infer a device limit" "$OUT" '(lambda r: all(r["encoder.hardware_" + name]["value"] == 0 for name in ("open", "active", "draining")) and r["encoder.hardware_limit"]["missing"] == "no_reader")({x["metric"]: x for x in d["rows"] if x["unit"] == "count"})'
check "the show's frames are timed" "$OUT" '(lambda r: r["show.budget"]["value"] > 10000 and r["show.used"].get("value") is not None and r["show.gap_max"]["value"] >= r["show.budget"]["value"] / 2 and r["cpu.show_thread"].get("value") is not None)({x["metric"]: x for x in d["rows"]})'
python3 -c 'import json,sys
d=json.load(open(sys.argv[1])); print("one sample costs", d["cost_us"], "us; one more encode:", d["extra"]["answer"], d["extra"]["reason"])
for x in d["rows"]: print("  ", x["metric"], x.get("subject",""), x.get("value"), x["unit"], x.get("missing") or "")' "$OUT"

# A busy machine makes some of the samples slow, seldom all of them, so the cheapest one is judged. Of 15 in a row at least two read
# the process table, which is done every 5 s or a little later. So the second dearest never costs less than the cheaper of those two,
# and one hiccup of the machine does not count.
: >"$FM_WORK/costs"
tries=0
while [ "$(sort -nu -k 1,1 "$FM_WORK/costs" | wc -l)" -lt 15 ]; do
    tries=$((tries + 1)); [ "$tries" -le 300 ] || fail "15 different samples within 300 reads: $(sort -nu -k 1,1 "$FM_WORK/costs" | tr '\n' ';')"
    cli stats
    python3 -c 'import json,sys; d=json.load(open(sys.argv[1])); print(d["at_ms"], d["cost_us"])' "$OUT" >>"$FM_WORK/costs"
    sleep 0.4
done
COSTS=$(sort -nu -k 1,1 "$FM_WORK/costs" | awk '{ print $2 }')
COST=$(echo "$COSTS" | sort -n | head -n 1)
SCAN=$(echo "$COSTS" | sort -n | tail -n 2 | head -n 1)
echo "samples cost $(echo "$COSTS" | tr '\n' ' ')us; the cheapest $COST us, the second dearest $SCAN us, $(ls /proc | grep -c '^[0-9]') processes here"
[ "$COST" -le "$STATS_COST_LIMIT_US" ] || fail "a sample costs at least $COST us, over $STATS_COST_LIMIT_US"
pass "a sample costs no more than $STATS_COST_LIMIT_US us"
[ "$SCAN" -le "$STATS_SCAN_LIMIT_US" ] || fail "a sample with the process table costs at least $SCAN us, over $STATS_SCAN_LIMIT_US"
pass "a sample that reads the process table costs no more than $STATS_SCAN_LIMIT_US us"

cli alerts test
if [ -n "$TRUSTED" ]; then
    heard 'len(rows) >= 2 and rows[0]["status"] == 503 and rows[1]["status"] == 204 and rows[0]["id"] == rows[1]["id"]' || fail "the refused test message is tried again under its own number"
    pass "a refused message is tried again under the same number"
fi
cli alerts set memory_high trigger=0.001 clear=0 hold=0
DELIVERED=0
if [ -n "$TRUSTED" ]; then
    DELIVERED=2
    heard 'any(r["body"].get("rule") == "memory_high" and r["body"]["event"] == "firing" for r in rows)' || fail "a rule that fires reaches the receiver"
    heard 'all(r["signed"] and r["fresh"] for r in rows)' || fail "every message is signed and fresh"
    pass "a firing rule reaches the receiver, signed and fresh"
else
    # A connection alone may take 5 s.
    alerts_say 'd["webhook"].get("last_error") == "tls"'
    [ ! -s "$HEARD" ] || fail "a receiver that nobody trusts was told something"
    check "a receiver that nobody trusts is tried, refused and told nothing" "$OUT" 'd["webhook"]["last_error"] == "tls" and d["webhook"]["delivered"] == 0'
fi
alerts_say 'any(a["rule"] == "MemoryHigh" for a in d["health"]["alerts"]) and d["webhook"]["delivered"] >= '"$DELIVERED"
check "the alert is active and the edit is kept" "$OUT" 'd["saved"] is True and any(a["rule"] == "MemoryHigh" for a in d["health"]["alerts"]) and d["webhook"]["delivered"] >= '"$DELIVERED"

before=$(ps -o rss= -p "$DAEMON")
FREEMIX_CONTROL_TOKEN="$OPERATOR" "$FM_BIN/freemix-cli" support-bundle "$FM_WORK/support.zip" --control "$CONTROL" || fail "making the bundle"
FM_PLANTED="$OPERATOR $VIEWER $ADMIN $FM_HOOK_SECRET $FM_WORK" python3 - "$FM_WORK/support.zip" <<'P' || fail "the bundle"
import hashlib, json, os, sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
assert z.testzip() is None
manifest = json.loads(z.read("manifest.json"))
for f in manifest["files"]:
    assert hashlib.sha256(z.read(f["name"])).hexdigest() == f["sha256"], f["name"]
everything = b"".join(z.read(n) for n in z.namelist())
for planted in os.environ["FM_PLANTED"].split():
    assert planted.encode() not in everything, "a planted secret or path"
log = z.read("daemon.log").decode()
assert "freemixd" in log, log
print("log lines", log.count("\n"))
print("files", " ".join(z.namelist()))
print("launch", z.read("launch.json").decode())
P
pass "the bundle matches its manifest and holds no token, secret or path"

end_daemon
grep -q '"memory_high"' "$RULES" || fail "the edited rule is in the station's file"
! grep -q "$FM_HOOK_SECRET" "$RULES" || fail "the secret stays out of the station's file"
[ "$(stat -c %a "$RULES")" = 600 ] || fail "the station's file stays private"
run_daemon
sleep 3
cli alerts
check "the rule and the alerts of the first run survive a restart, with the time of day" "$OUT" 'any(r["rule"] == "MemoryHigh" and r["trigger_milli"] == 1 for r in d["rules"]) and all(n["at_ms"] < 20000 for n in d["history"]) and any(p["rule"] == "MemoryHigh" and p["kind"] == "Firing" and 0 < __import__("time").time() * 1000 - p["at_unix_ms"] < 600000 for p in d["past"])'

# A receiver that takes a connection and never answers costs the show nothing. The daemon gives it 5 s, so a show that waited for one
# message would stand still for 5 s. The number of lost frames does not tell that from a busy machine, which took 100 of them in one run.
# The longest pause of the last minute does. STATS_STALL_S=5 stops the daemon that long, and then this must fail.
kill -STOP "$GUARD"
for n in 1 2 3 4 5 6; do cli alerts test; done
if [ -n "${STATS_STALL_S:-}" ]; then kill -STOP "$DAEMON"; sleep "$STATS_STALL_S"; kill -CONT "$DAEMON"; fi
alerts_say 'd["webhook"].get("last_error") == "timeout"'
# The page is made once a second. The next one could still be from before the show woke up.
sleep 2
check "the daemon waited for a receiver that does not answer" "$OUT" 'd["webhook"]["queued"] >= 1 and d["webhook"]["last_error"] == "timeout"'
cli stats
PAUSE=$(field "$OUT" 'next(x["value"] for x in d["rows"] if x["metric"] == "show.gap_max")')
[ "$PAUSE" -lt 2500000 ] || fail "the show stood still for $PAUSE us while the receiver did not answer"
pass "the show keeps its pace meanwhile (its longest pause was $PAUSE us, with $(field "$OUT" 'next(x["value"] for x in d["rows"] if x["metric"] == "show.skipped")') frames skipped since the start)"
kill -KILL "$GUARD"; wait "$GUARD" 2>/dev/null || true; GUARD=""
cli alerts test
alerts_say 'd["webhook"].get("last_error") == "unreachable"'
check "undelivered messages wait and say why" "$OUT" 'd["webhook"]["queued"] >= 1 and d["webhook"]["last_error"] == "unreachable"'
echo "resident before the bundle ${before} KiB, now $(ps -o rss= -p "$DAEMON") KiB (another run)"
end_daemon
if [ -z "$TRUSTED" ]; then
    lacks "a private mount (a user namespace of its own, or FM_E2E_SUDO_MOUNT=1 and sudo -n), for the messages that the webhook's receiver gets; all else passed"
fi
