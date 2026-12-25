#!/bin/sh
# From this computer: replaces the keys that a machine's job server accepts, at once and without ending a job.   keys.sh MACHINE KEY_FILE
#   KEY_FILE has one key on a line. Two lines while clients change over; then again with the new one alone.
set -eu
id=$1 key=$2; here=$(cd "$(dirname "$0")" && pwd); W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
grep -qE '^.{32,}$' "$key" || { echo "keys.sh: $key holds no key of 32 characters or more" >&2; exit 2; }
say() { "$@" >"$W/said" 2>&1 || { cat "$W/said" >&2; echo "keys.sh: failed: $1 $2" >&2; exit 1; }; }
say boat network set "$id" --inbound open --wait
trap 'boat network set "$id" --inbound boat-only --wait >/dev/null 2>&1 || echo "keys.sh: $id is still open" >&2; rm -rf "$W"' EXIT
boat exec "$id" --stream --json --timeout 30 -- 'umask 077; : >fm/key' | python3 -I "$here/plain.py"
say boat files put "$id" "$key" /home/user/fm/key
boat exec "$id" --stream --json --timeout 60 -- 'docker exec -i fm sh -c "umask 077; cat >/run/fm/keys.new && mv /run/fm/keys.new /run/fm/keys && grep -cE ^.{32,}$ /run/fm/keys" <fm/key; c=$?; rm -f fm/key; exit $c' | python3 -I "$here/plain.py"
