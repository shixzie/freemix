#!/bin/sh
# The real daemon with 1, 4 and 8 live sources, one of them on air and recorded: ticks that had no new picture,
# by the daemon's own counter and by the numbers in the recording, its frame clock, and what the show thread costs.
#   SOURCE_COUNTS="1 4 8"   SOURCE_KINDS="rtsp"   rtsp, srt and file, given to the sources in turn
#   SOURCE_RATE=1080p30     SOURCE_FADES=1        crossfades between two live sources without a pause
#   SOURCE_NODES=8          compressed 1080p30 capture nodes beside them (needs freemix-capture-node)
#   PERF_SECONDS (30)   PERF_CPUS (8) processors for the daemon and its FFmpeg   PERF_PROFILE=1 the show thread by function
# The senders run on the other processors. If $FM_BIN also holds freemixd-before, that one is measured first and may fail.
. tools/e2e/lib.sh
need python3 ffmpeg ffprobe taskset curl
case "${SOURCE_KINDS:-}" in *srt*) need_ffmpeg srt ;; esac
for b in freemixd freemix-cli; do need_binary "$b"; done
[ "${SOURCE_NODES:-0}" = 0 ] || need_binary freemix-capture-node
. tools/e2e/url_server.sh
if [ -n "${PERF_PROFILE:-}" ] && ! command -v perf >/dev/null; then
    { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends linux-perf; } >"$FM_WORK/apt.log" 2>&1 || echo "NOTE no perf(1) here"
fi
PERF_PROTOCOL_MINOR=$(sed -n 's/^pub const PROTOCOL_MINOR[^=]*= *\([0-9]*\).*/\1/p' pkgs/protocol/*.blood | head -1); export PERF_PROTOCOL_MINOR
PERF_SECONDS="${PERF_SECONDS:-30}"; export PERF_SECONDS
# SOURCE_DAEMONS="freemixd-old freemixd" names others, freemixd-old with freemix-cli-old if that is there.
for d in ${SOURCE_DAEMONS:-freemixd-before freemixd}; do
    [ -x "$FM_BIN/$d" ] || continue
    ROOT="$FM_WORK/$d"; mkdir -p "$ROOT/bin" "$ROOT/media"
    cp "$FM_BIN/$d" "$ROOT/bin/freemixd"; # A daemon of another commit needs the CLI of that commit.
    cli="$FM_BIN/freemix-cli${d#freemixd}"; [ -x "$cli" ] || cli="$FM_BIN/freemix-cli"; cp "$cli" "$ROOT/bin/freemix-cli"
    [ "${SOURCE_NODES:-0}" = 0 ] || cp "$FM_BIN/freemix-capture-node" "$ROOT/bin/"
    ln -s "$FM_WORK/mediamtx" "$ROOT/mediamtx"
    echo "== $d"
    code=0; python3 -u tools/e2e/source_load.py "$ROOT" || code=$?
    # 3: measured, and not good enough. Anything else is no measurement.
    if [ "$code" = 0 ]; then pass "$d has a picture for every tick of every live source"
    elif [ "$code" = 3 ] && [ "$d" != freemixd ]; then echo "  (this daemon is only here for comparison)"
    else fail "source_load on $d, code $code"; fi
done
