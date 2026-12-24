# Sourced: installs nginx with its RTMP and stream modules and libsrt's srt-live-transmit. Needs root and apt.
if ! command -v srt-live-transmit >/dev/null || ! [ -e /usr/lib/nginx/modules/ngx_rtmp_module.so ] || ! [ -e /usr/lib/nginx/modules/ngx_stream_module.so ]; then
    n=0
    until { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends nginx libnginx-mod-rtmp libnginx-mod-stream srt-tools; } >"$FM_WORK/apt.log" 2>&1; do
        n=$((n + 1)); [ "$n" -lt 10 ] || fail "cannot install the receivers: $(tail -n 2 "$FM_WORK/apt.log")"
        sleep 6
    done
    # The package may start a server of its own.
    nginx -s stop >/dev/null 2>&1 || true
fi
