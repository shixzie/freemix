#!/bin/sh
# Somebody at another address keeps asking the real daemon for handshakes, with a copy of a real node's first
# words, while a paired node connects and reconnects, and then stays on air for FM_CROWD_SECONDS (180) of it. If $FM_BIN also holds freemixd-before, that daemon goes
# first, for comparison. Needs freemixd, freemix-cli and freemix-capture-node; Linux, for its 127.0.0.2.
. tools/e2e/lib.sh
need python3 ffmpeg taskset
for b in freemixd freemix-cli freemix-capture-node; do need_binary "$b"; done
for d in freemixd-before freemixd; do
    [ -x "$FM_BIN/$d" ] || continue
    ROOT="$FM_WORK/$d"; mkdir -p "$ROOT/bin" "$ROOT/media"
    cp "$FM_BIN/$d" "$ROOT/bin/freemixd"; cp "$FM_BIN/freemix-cli" "$FM_BIN/freemix-capture-node" "$ROOT/bin/"
    echo "== $d"
    code=0; python3 -u tools/e2e/relay_crowd.py "$ROOT" || code=$?
    # 3: measured, and not good enough. Anything else is no measurement.
    if [ "$code" = 0 ]; then pass "$d lets a paired node in while another address floods it"
    elif [ "$code" = 3 ] && [ "$d" != freemixd ]; then echo "  (expected: this daemon takes every caller for one address)"
    else fail "relay_crowd on $d, code $code"; fi
done
