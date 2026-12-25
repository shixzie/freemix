#!/bin/sh
# From this computer: one build machine from a saved image, serving fm-sbx and fm-sbx-app.
#   tools/ci/image/machine.sh NUMBER NAME TYPE KEY_FILE URL_PREFIX [BUILD_FLAGS] [MOST] [-- MACHINE]
#     NUMBER      of the image (snapshot fm-ci-build-NUMBER)       TYPE  default or large (a daemon build needs large)
#     KEY_FILE    the pool's key, at least 32 characters           URL_PREFIX  writes PREFIX.8791, PREFIX.8792 and PREFIX.id
#     the rest    as for up.sh: default "--dev" 3
#   FM_TTL=SECONDS before the machine stops by itself (default 3600), or FM_TTL=none for a machine that people work on.
#   FM_PROJECT=NAME, the label (default freemix-ci). Slot machines take another one: fmci counts its label against its limit.
#   With `-- MACHINE` it (re)starts the servers of a machine that is there: after a resume, or for a new key.
set -eu
[ $# -ge 5 ] || { sed -n 2,10p "$0" >&2; exit 2; }
here=$(cd "$(dirname "$0")" && pwd); number=$1 name=$2 type=$3 key=$4 prefix=$5; shift 5
flags=--dev most=3 id=""
[ $# = 0 ] || [ "$1" = -- ] || { flags=$1; shift; }
[ $# = 0 ] || [ "$1" = -- ] || { most=$1; shift; }
[ $# = 0 ] || id=$2
grep -qE '^.{32,}$' "$key" || { echo "machine.sh: $key holds no key of 32 characters or more" >&2; exit 2; }
W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
say() { "$@" >"$W/said" 2>&1 || { cat "$W/said" >&2; echo "machine.sh: failed: $1 $2 (machine ${id:-none})" >&2; exit 1; }; }
on() { boat exec "$id" --stream --json --timeout "$1" -- "$2" | python3 -I "$here/plain.py"; }
if [ -z "$id" ]; then
    if [ "${FM_TTL:-3600}" = none ]; then set -- --no-auto-stop; else set -- --ttl "${FM_TTL:-3600}"; fi
    boat new --no-env --from "fm-ci-build-$number" --type "$type" "$@" --inbound open --name "$name" --label "project=${FM_PROJECT:-freemix-ci}" --label "image=$number" --json >"$W/new" 2>&1 || { cat "$W/new" >&2; exit 1; }
    id=$(python3 -I -c 'import json,sys
for l in open(sys.argv[1]):
    if l.startswith("{"):
        e=json.loads(l)
        if e.get("event")=="ready": print(e["id"])' "$W/new")
    [ -n "$id" ] || { cat "$W/new" >&2; exit 1; }
    echo "machine $id"
else say boat network set "$id" --inbound open --wait; fi
on 60 'umask 077; : >fm/key'
for f in up.sh jobserver.py toolchain.sh toolchains; do say boat files put "$id" "$here/$f" "/home/user/fm/$f"; done   # The tree's own, which may be newer than the image.
say boat files put "$id" "$key" /home/user/fm/key
on 600 "sh fm/up.sh '$flags' $most"
say boat network set "$id" --inbound boat-only --wait
for port in 8791 8792; do
    say boat host "$id" "$port" --localhost --public --json
    python3 -I -c 'import json,sys
u=[json.loads(l).get("url") for l in open(sys.argv[1]) if l.startswith("{")]
u=[x for x in u if x]; print(u[-1].rstrip("/")) if u else sys.exit("no url: "+open(sys.argv[1]).read())' "$W/said" >"$prefix.$port"
    # The key goes to our own machine's address and nowhere else, and never without encryption.
    url=$(cat "$prefix.$port"); printf '%s\n' "$url" | grep -qxE "https://[a-z0-9-]+-$port\.on\.boat\.dev" || { echo "machine.sh: $prefix.$port is no address of a machine" >&2; exit 1; }
    n=0; until curl --proto =https -sS -m 10 -H "X-Fm-Key: $(head -n 1 "$key")" "$url/health" 2>/dev/null | grep -q '"jobs"'; do
        n=$((n + 1)); [ "$n" -lt 20 ] || { echo "machine.sh: $prefix.$port does not answer (machine $id)" >&2; exit 1; }; sleep 2; done
done
echo "$id" >"$prefix.id"
echo "SERVING $name $id"
