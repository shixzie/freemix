#!/bin/sh
# What `freemix-cli doctor` says of other programs: first of the real ones, all installed, then of each one
# crippled on purpose, by its stable words. The last part asks the same as an agent does.
# Needs freemix-cli, freemixd and freemix-desktop in $FM_BIN, and root.
# Outside its work folder it changes a folder in /tmp and the user fmdoctor, and puts it back at its end.
. tools/e2e/lib.sh
want_root "for a user of its own"
umask 022
if ! command -v chromium >/dev/null || ! command -v soffice >/dev/null || ! command -v pdftoppm >/dev/null || ! command -v pipewire >/dev/null || ! command -v wireplumber >/dev/null || ! command -v fc-list >/dev/null ||
    ! command -v dbus-run-session >/dev/null || ! command -v runuser >/dev/null || [ -z "$(fc-list :lang=ja family)" ] || [ -z "$(fc-list :lang=hi family)" ] || [ -z "$(fc-list :lang=und-zsye family)" ]; then
    lacks_packages chromium libreoffice-impress poppler-utils pipewire wireplumber fontconfig dbus dbus-x11 util-linux fonts-noto-core fonts-noto-cjk fonts-noto-color-emoji
fi
need ffmpeg ffprobe chromium soffice pdftoppm pipewire fc-list dbus-run-session runuser python3 unshare mount
need_binary freemix-cli
need_binary freemixd
need_binary freemix-desktop

# A person who is not root: Chromium gives root no sandbox.
WHO=fmdoctor
# In /tmp, so that this person has a way to it.
ROOM="$(mktemp -d /tmp/fmdoctor.XXXXXX)"
leave() {
    code=$?
    trap - EXIT INT TERM
    pkill -KILL -u "$WHO" 2>/dev/null || true
    rm -rf "$ROOM"
    give_back
    exit "$code"
}
trap leave EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
borrow_user "$WHO" --create-home --shell /bin/sh
chmod 755 "$ROOM"
mkdir -p "$ROOM/bin" "$ROOM/run" "$ROOM/fake"
cp "$FM_BIN/freemix-cli" "$FM_BIN/freemixd" "$FM_BIN/freemix-desktop" "$ROOM/bin/"
chown -R "$WHO" "$ROOM"
chmod 700 "$ROOM/run"
PLAIN=/usr/bin:/bin
as() { runuser -u "$WHO" -- env -i HOME="/home/$WHO" PATH="${TRY_PATH:-$PLAIN}" LC_ALL=C.UTF-8 TMPDIR=/tmp XDG_RUNTIME_DIR="$ROOM/run" "$@"; }
look() { as "$@" "$ROOM/bin/freemix-cli" doctor --json >"$FM_WORK/said" 2>"$FM_WORK/err" || true; [ -s "$FM_WORK/said" ] || { cat "$FM_WORK/err"; fail "doctor says nothing"; }; }
# finds CHECK WORD STATE
finds() {
    python3 - "$FM_WORK/said" "$@" <<'P' || fail "doctor: wanted $*"
import json, sys
rows = [c for c in json.load(open(sys.argv[1]))["checks"] if c["check"] == sys.argv[2]]
if not any(c["finding"] == sys.argv[3] and c["state"] == sys.argv[4] and c["detail"] for c in rows):
    print("  it says", rows)
    sys.exit(1)
P
}
fake() { printf '#!/bin/sh\n%s\n' "$2" >"$ROOM/fake/$1"; chmod 755 "$ROOM/fake/$1"; }
clear_fakes() { rm -rf "$ROOM/fake"; mkdir "$ROOM/fake"; }

# ---- Everything installed
as pipewire >"$FM_WORK/pipewire" 2>&1 &
PW=$!
n=0
while [ ! -S "$ROOM/run/pipewire-0" ]; do n=$((n + 1)); [ "$n" -lt 50 ] || { cat "$FM_WORK/pipewire"; fail "PipeWire does not start"; }; sleep 0.2; done
look
for row in media.ffmpeg media.ffprobe media.codecs media.trial web.chromium slides.office slides.pages slides.wall slides.files slides.fonts desktop.pipewire fonts system.kernel; do finds "$row" ok ok; done
python3 -c 'import json,sys
for c in json.load(open(sys.argv[1]))["checks"]:
    if c["check"].split(".")[0] in ("media","web","slides","desktop","fonts","system"): print("  %-9s %-26s %s" % (c["finding"], c["check"], c["detail"]))' "$FM_WORK/said"
pass "with everything installed doctor finds FFmpeg, Chromium with its sandbox, LibreOffice, PipeWire and fonts in order"
finds desktop.portal unreachable warning
look dbus-run-session --
finds desktop.portal.screens lacks warning
finds desktop.portal.keys lacks warning
pass "no session, and a session without a portal, are told apart"
pkill -u "$WHO" -x pipewire || fail "PipeWire is gone already"
wait "$PW" 2>/dev/null || true
look
finds desktop.pipewire unreachable warning
pass "a stopped PipeWire is found"

# ---- FFmpeg, with the real one behind the stand-in
TRY_PATH="$ROOM/fake:$PLAIN"
fake ffmpeg 'case "$*" in *libx264*) echo "Unknown encoder libx264" >&2; exit 1 ;; *-encoders*) /usr/bin/ffmpeg "$@" | grep -v " libx264 " ;; *) exec /usr/bin/ffmpeg "$@" ;; esac'
look
finds media.encoder.libx264 lacks failed
finds media.trial silent failed
fake ffmpeg 'case "$*" in *-protocols*) /usr/bin/ffmpeg "$@" | grep -v "^ *srt$" ;; *) exec /usr/bin/ffmpeg "$@" ;; esac'
look
finds media.protocol.srt lacks warning
finds media.trial ok ok
fake ffmpeg 'case "$*" in *-version*) echo "ffmpeg version 4.4.2-0ubuntu0.22.04.1 Copyright (c)" ;; *) exec /usr/bin/ffmpeg "$@" ;; esac'
look
finds media.ffmpeg old failed
fake ffmpeg 'exit 127'
look
finds media.ffmpeg silent failed
clear_fakes
fake ffprobe 'kill -SEGV $$'
look
finds media.ffprobe silent failed
finds media.ffmpeg ok ok
clear_fakes
# A PATH with everything but FFmpeg.
mkdir "$ROOM/few"
for f in /usr/bin/*; do case "${f##*/}" in ffmpeg | ffprobe) ;; *) ln -s "$f" "$ROOM/few/" ;; esac; done
TRY_PATH="$ROOM/few"
look
finds media.ffmpeg missing failed
finds media.ffprobe missing failed
rm -rf "$ROOM/few"
pass "an FFmpeg without x264, without SRT, too old, broken or absent is told apart"

# ---- Presentations and fonts
TRY_PATH="$ROOM/fake:$PLAIN"
fake soffice 'exit 1'
fake libreoffice 'exit 1'
fake unshare 'echo "unshare: Operation not permitted" >&2; exit 1'
fake fc-list 'case "$1" in :lang=ar | :lang=ja) ;; *) exec /usr/bin/fc-list "$@" ;; esac'
look
finds slides.office silent warning
# Our own filter takes the place of the namespaces.
finds slides.wall ok ok
finds slides.files ok ok
finds fonts.ar lacks warning
finds fonts.ja lacks warning
fake fc-list 'exit 1'
look
finds fonts missing warning
finds slides.fonts unknown warning
clear_fakes
TRY_PATH=$PLAIN
pass "a broken LibreOffice and missing fonts are found, and forbidden namespaces do not open the network to converters"

# ---- Chromium lies at fixed places, so the stand-in is mounted over it, for doctor only
PLACES=$(sed -n '/const CHROMIUM_PLACES/,/\]$/p' pkgs/browser/*.blood | grep -o '"/[^"]*"' | tr -d '"' | sort -u)
[ -n "$PLACES" ] || fail "pkgs/browser names no place of Chromium"
export PLACES
over() {
    printf '#!/bin/sh\n%s\n' "$1" >"$FM_WORK/chromium"
    chmod 755 "$FM_WORK/chromium"
    # shellcheck disable=SC2016
    unshare -m sh -c 'new=$1; shift; n=0
        for at in $PLACES; do [ ! -e "$at" ] || { mount --bind "$new" "$(readlink -f "$at")" && n=$((n + 1)); }; done
        [ "$n" -gt 0 ] && exec "$@"' sh "$FM_WORK/chromium" \
        runuser -u "$WHO" -- env -i HOME="/home/$WHO" PATH="$PLAIN" LC_ALL=C.UTF-8 TMPDIR=/tmp XDG_RUNTIME_DIR="$ROOM/run" "$ROOM/bin/freemix-cli" doctor --json >"$FM_WORK/said" 2>"$FM_WORK/err" || true
    [ -s "$FM_WORK/said" ] || { cat "$FM_WORK/err"; fail "doctor says nothing"; }
}
over 'echo "Chromium 103.0.5060.53 snap"'
finds web.chromium old warning
over 'case "$*" in --version) echo "Chromium 143.0.7499.109" ;; *) exit 0 ;; esac'
finds web.chromium silent warning
over 'exit 127'
finds web.chromium silent warning
# The real one refuses root its sandbox.
env -i HOME=/root PATH="$PLAIN" LC_ALL=C.UTF-8 "$ROOM/bin/freemix-cli" doctor --json >"$FM_WORK/said" 2>/dev/null || true
finds web.chromium blocked warning
pass "a Chromium that is too old, broken, or without its sandbox is told apart"

# ---- In words, and for agents
for lang in es ar; do
    mkdir -p "$ROOM/locale"; cp locale/ar.po "$ROOM/locale/"; chmod -R o+rX "$ROOM/locale"
    as env FREEMIX_LOCALE_DIR="$ROOM/locale" "$ROOM/bin/freemix-cli" --lang "$lang" doctor >"$FM_WORK/$lang" 2>&1 || true
    [ "$(wc -l <"$FM_WORK/$lang")" -gt 15 ] || { cat "$FM_WORK/$lang"; fail "doctor in $lang"; }
    if grep -nE 'without|needs|Install|which|cannot|shows pages|no desktop' "$FM_WORK/$lang"; then fail "doctor speaks English in $lang"; fi
done
pass "doctor speaks Spanish and Arabic"
as "$ROOM/bin/freemix-cli" doctor --json >"$FM_WORK/said" 2>/dev/null || true
as "$ROOM/bin/freemix-cli" agent call installation.check "{}" >"$FM_WORK/agent" 2>&1 || true
python3 - "$FM_WORK/said" "$FM_WORK/agent" <<'P' || { head -c 600 "$FM_WORK/agent"; fail "the agent method says something else"; }
import json, sys
a = json.load(open(sys.argv[1]))
text = open(sys.argv[2]).read()
b = json.loads(text[text.index("{"):])
while isinstance(b, dict) and "checks" not in b:
    b = next(v for v in b.values() if isinstance(v, dict))
key = lambda d: [(c["check"], c["state"], c["finding"]) for c in d["checks"]]
assert key(a) == key(b), set(key(a)) ^ set(key(b))
P
pass "installation.check gives an agent the same findings"
echo "PASS doctor_tools"
