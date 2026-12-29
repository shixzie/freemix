# Sourced: nginx with its RTMP and stream modules and libsrt's srt-live-transmit must be here. The name is from when this installed them.
if ! command -v srt-live-transmit >/dev/null || ! [ -e /usr/lib/nginx/modules/ngx_rtmp_module.so ] || ! [ -e /usr/lib/nginx/modules/ngx_stream_module.so ]; then
    lacks_packages nginx libnginx-mod-rtmp libnginx-mod-stream srt-tools
fi
