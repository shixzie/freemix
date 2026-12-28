#!/bin/sh
# A deck with a macro that starts when the deck is opened, against each safeguard of the converter's
# LibreOffice settings on its own: which one stops it? Runs as a user made for this test, who owns nothing.
# Needs root for the user. Needs no FreeMix program.
. tools/e2e/lib.sh
[ "$(id -u)" = 0 ] || fail "this script makes a user and must run as root on a throwaway machine"
have() { command -v soffice && dpkg -s libreoffice-impress python3-uno && /usr/bin/python3 -c 'import uno, PIL, lxml'; }
have >/dev/null 2>&1 || lacks_packages libreoffice-impress python3-uno python3-lxml python3-pil procps
want_peer pptx pptx
SAFE="$(mktemp -d /tmp/macro-safeguards.XXXXXX)"
WHO="fm-macro-$$"
gone() {
    pkill -KILL -u "$WHO" 2>/dev/null || true
    userdel -r "$WHO" >/dev/null 2>&1 || true
    rm -rf "$SAFE"
}
trap gone EXIT INT TERM
cp -R "$FM_PEERS/pptx" "$SAFE/py"
useradd -m -s /usr/sbin/nologin "$WHO"
# It must read the settings in the source, and nothing else of root's.
mkdir -p "$SAFE/tree/pkgs/presentations" "$SAFE/tree/tools"
cp pkgs/presentations/render_tools.blood "$SAFE/tree/pkgs/presentations/"
cp tools/e2e/macro_safeguards.py tools/e2e/presentation_decks.py "$SAFE/tree/tools/"
chmod -R a+rX "$SAFE"
soffice --version | head -1
runs="${1:-3}"
n=1
while [ "$n" -le "$runs" ]; do
    install -d -o "$WHO" -m 700 "$SAFE/run-$n"
    (cd "$SAFE/tree" && runuser -u "$WHO" -- env -i PATH="$PATH" HOME="$SAFE/run-$n" TMPDIR="$SAFE/run-$n" RUN="$SAFE/run-$n" PYTHONPATH="$SAFE/py" PYTHONDONTWRITEBYTECODE=1 \
        timeout 400 /usr/bin/python3 tools/macro_safeguards.py) || fail "macro safeguards run $n"
    pass "macro safeguards run $n of $runs"
    n=$((n + 1))
done
pass "macro_safeguards"
