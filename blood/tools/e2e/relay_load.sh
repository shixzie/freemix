#!/bin/sh
# The real daemon with 0, 1, 4 and 8 sealed, compressed 1080p30 capture nodes at once: its frame clock and
# each node's delay from capture to decoded picture, both as the daemon itself reports them.
#   RELAY_NODES="1 4 8"   PERF_SECONDS (30)   PERF_CPUS (8) processors for the daemon and its encoders
# The nodes and their cameras run on the other processors. If $FM_BIN also holds freemixd-before, that daemon
# is measured first, for comparison, and may fail. Needs optimised freemixd, freemix-cli and freemix-capture-node:
# an unoptimised node cannot compress 1080p30, and its camera then stops again and again.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe taskset
for b in freemixd freemix-cli freemix-capture-node; do need_binary "$b"; done
PERF_PROTOCOL_MINOR=$(sed -n 's/^pub const PROTOCOL_MINOR[^=]*= *\([0-9]*\).*/\1/p' pkgs/protocol/*.blood | head -1); export PERF_PROTOCOL_MINOR
PERF_SECONDS="${PERF_SECONDS:-30}"; export PERF_SECONDS
for d in freemixd-before freemixd; do
    [ -x "$FM_BIN/$d" ] || continue
    ROOT="$FM_WORK/$d"; mkdir -p "$ROOT/bin" "$ROOT/media"
    cp "$FM_BIN/$d" "$ROOT/bin/freemixd"; cp "$FM_BIN/freemix-cli" "$FM_BIN/freemix-capture-node" "$ROOT/bin/"
    echo "== $d"
    code=0; python3 -u tools/e2e/relay_load.py "$ROOT" || code=$?
    # 3: measured, and not good enough. Anything else is no measurement.
    if [ "$code" = 0 ]; then pass "$d keeps its frame clock with every number of nodes"
    elif [ "$code" = 3 ] && [ "$d" != freemixd ]; then echo "  (expected: this daemon decodes on the show's thread)"
    else fail "relay_load on $d, code $code"; fi
done
