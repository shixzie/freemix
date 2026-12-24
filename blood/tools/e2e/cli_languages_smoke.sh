#!/bin/sh
# The built freemix-cli in several languages: people read them, programs do not see them.
set -eu
C="$FM_BIN/freemix-cli"
W="$FM_WORK"
fail() { echo "FAIL: $*"; exit 1; }
unset LC_ALL LC_MESSAGES LANG FREEMIX_LOCALE_DIR || true

"$C" help >"$W/en"
LANG=es_ES.UTF-8 "$C" help >"$W/es"
"$C" --lang es help >"$W/es2"
LC_ALL=C LANG=es_ES.UTF-8 "$C" help >"$W/c"
cmp "$W/es" "$W/es2" || fail "LANG and --lang differ"
cmp "$W/en" "$W/c" || fail "LC_ALL=C is not English"
grep -q 'Uso:' "$W/es" || fail "help is not in Spanish"
[ "$(wc -l <"$W/en")" = "$(wc -l <"$W/es")" ] || fail "help has other lines"
if "$C" --lang xx help >/dev/null 2>"$W/why"; then fail "unknown language accepted"; fi
grep -q 'unknown language `xx`' "$W/why" || fail "no reason for xx"

"$C" new "$W/show.freemix" >/dev/null
n=0
same() {
    code=0; "$C" "$@" >"$W/a" 2>"$W/a2" </dev/null || code=$?
    for tag in es es-MX ar-XB; do
        other=0; "$C" --lang "$tag" "$@" >"$W/b" 2>"$W/b2" </dev/null || other=$?
        [ "$code" = "$other" ] && cmp "$W/a" "$W/b" && cmp "$W/a2" "$W/b2" || fail "$tag changes: $*"
        n=$((n + 1))
    done
    other=0; LC_ALL=es_ES.UTF-8 "$C" "$@" >"$W/b" 2>"$W/b2" </dev/null || other=$?
    [ "$code" = "$other" ] && cmp "$W/a" "$W/b" && cmp "$W/a2" "$W/b2" || fail "LC_ALL changes: $*"
}
same status "$W/show.freemix" --json
same status "$W/none.freemix" --json
same agent help
same agent search input
same agent search "" --all
same agent call show.status '{}' --timeout-ms 200
same agent call no.such.tool '{}'
same agent wrong
same code --eval 'return 1 + 1'
[ -s "$W/a" ] || [ -s "$W/a2" ] || fail "no answer to compare"
echo "ok: $n answers for programs and agents are the same bytes in es, es-MX and ar-XB"
