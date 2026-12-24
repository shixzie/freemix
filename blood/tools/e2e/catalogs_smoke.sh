#!/bin/sh
# freemix-verify catalogs: exports the texts of this source tree and checks the files again.
set -eu
V="$FM_BIN/freemix-verify"
D="$FM_WORK/lang"
fail() { echo "FAIL: $*"; exit 1; }

"$V" catalogs export "$D" .. || fail "export"
"$V" catalogs export "$FM_WORK/again" .. >/dev/null
cmp "$D/es.po" "$FM_WORK/again/es.po" || fail "two exports differ"
"$V" catalogs check "$D" .. || fail "the exported files do not pass the check"

# GNU gettext, where it is installed, must take the files too.
if command -v msgfmt >/dev/null; then
    msgfmt -c -o /dev/null "$D/es.po" || fail "msgfmt refuses es.po"
    echo "ok: msgfmt takes es.po"
else
    echo "skip: msgfmt is not installed"
fi

# One changed value name must be found, with its line.
sed 's/^\(msgstr ".*\){\([a-z]*\)}/\1{wrong_\2}/' "$D/es.po" >"$D/es.new"
mv "$D/es.new" "$D/es.po"
if "$V" catalogs check "$D" .. >/dev/null 2>"$FM_WORK/why"; then fail "wrong values pass the check"; fi
grep -q 'the values differ: expected' "$FM_WORK/why" || fail "the reason is missing"
echo "ok: wrong values are refused: $(head -1 "$FM_WORK/why")"
if [ -e tools/e2e/.catalogs_show ]; then cat "$FM_WORK/again/es.po"; fi
