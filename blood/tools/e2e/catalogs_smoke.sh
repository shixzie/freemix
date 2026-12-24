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

# GNU gettext must take every file too, and find the same messages in each.
command -v msgfmt >/dev/null 2>&1 || { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends gettext; } >"$FM_WORK/apt.log" 2>&1 || fail "cannot install gettext"
for file in "$D/en.po" "$D/es.po" locale/*.po; do
    msgfmt --check --check-format --statistics -o /dev/null "$file" 2>"$FM_WORK/gettext" || { cat "$FM_WORK/gettext"; fail "msgfmt refuses $file"; }
    echo "ok: msgfmt takes $(basename "$file"): $(tail -1 "$FM_WORK/gettext")"
done
# The template has neither Studio's texts without Spanish nor a language, so each file is compared on what it covers.
msgcmp --use-untranslated "$D/en.po" "$D/messages.pot" 2>"$FM_WORK/gettext" || { tail -5 "$FM_WORK/gettext"; fail "en.po misses messages of the template"; }
msgcmp --use-untranslated "$D/es.po" "$D/messages.pot" 2>"$FM_WORK/gettext" || { tail -5 "$FM_WORK/gettext"; fail "es.po misses messages of the template"; }
echo "ok: msgcmp finds every message of the template in en.po and es.po"

# The files that come with FreeMix pass FreeMix's own check, and cover the pages and the command line.
"$V" catalogs check locale .. >"$FM_WORK/own" 2>&1 || { head -5 "$FM_WORK/own"; fail "locale/ does not pass the check"; }
python3 - "$D/messages.pot" locale/ar.po <<'P' || fail "locale/ar.po is behind the source"
import re, sys
def ids(path):
    return {m for m in re.findall(r'^msgctxt "((?:cli|web|guest|draw)\.[^"]+)"', open(path, encoding="utf-8").read(), re.M)}
want, have = ids(sys.argv[1]), ids(sys.argv[2])
if want - have or have - want:
    print("missing %d: %s; gone %d: %s" % (len(want - have), sorted(want - have)[:5], len(have - want), sorted(have - want)[:5]))
    sys.exit(1)
print("ok: ar.po has all %d messages of the pages and the command line (machine-drafted, not reviewed)" % len(want))
P

# One changed value name must be found, with its line.
sed 's/^\(msgstr ".*\){\([a-z]*\)}/\1{wrong_\2}/' "$D/es.po" >"$D/es.new"
mv "$D/es.new" "$D/es.po"
if "$V" catalogs check "$D" .. >/dev/null 2>"$FM_WORK/why"; then fail "wrong values pass the check"; fi
grep -q 'the values differ: expected' "$FM_WORK/why" || fail "the reason is missing"
echo "ok: wrong values are refused: $(head -1 "$FM_WORK/why")"
echo "PASS catalogs_smoke"
