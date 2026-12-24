#!/bin/sh
# How a detached soak in SOAK_DIR is doing, or its verdict. SOAK_STOP=1 ends it with all it started.
. tools/e2e/lib.sh
SOAK="${SOAK_DIR:?set SOAK_DIR}"
if [ -n "${SOAK_STOP:-}" ] && [ -e "$SOAK/running" ]; then
    kill -TERM -"$(cat "$SOAK/running")" 2>/dev/null || true
    sleep 5; kill -KILL -"$(cat "$SOAK/running")" 2>/dev/null || true
    pkill -KILL -f "$SOAK/" 2>/dev/null || true
    rm -f "$SOAK/running"
fi
if [ -e "$SOAK/verdict" ]; then cat "$SOAK/driver.log" "$SOAK/judge.log"; echo "VERDICT $(cat "$SOAK/verdict")"; exit 0; fi
python3 - "$SOAK" <<'P'
import json, os, sys, time
d = sys.argv[1]
def tail(name):
    try: return [json.loads(l) for l in open(d + "/" + name).read().splitlines()[-3000:] if l.endswith("}")]
    except OSError: return []
s, e = tail("samples.jsonl"), tail("events.jsonl")
if not s: print("no sample yet;", open(d + "/driver.log").read()[-600:]); sys.exit()
r = s[-1]
print("sample %.0f s old, %d samples over %.1f min, disk %.0f GiB free, load %.1f" % (time.time() - r["at"], len(s), (r["at"] - s[0]["at"]) / 60, r["free_gib"], r["load"]))
print("daemon %d MiB (first %d), fds %d, threads %d, children %d" % (r["daemon"]["rss"] >> 10, s[0]["daemon"]["rss"] >> 10, r["daemon"]["fds"], r["daemon"]["threads"], len(r["children"])))
print("commands", sum(x["kind"] in ("agent", "remote", "code") for x in e), "refused", sum(bool(x.get("code")) for x in e))
for x in (r.get("media") or {}).get("destinations", []): print(" ", {k: x[k] for k in ("kind", "id", "state", "accepted", "repeated", "silent", "dropped", "reconnects", "fault")})
P
[ ! -e "$SOAK/judge.log" ] || tail -5 "$SOAK/judge.log"
