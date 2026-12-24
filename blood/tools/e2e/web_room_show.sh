#!/bin/sh
# A three-minute show run from the control room in a browser (FM_WEB_BROWSER: chromium, firefox or webkit) against the
# real freemixd with FFmpeg's sources, and the judgement of its recording. WebKit here is WebKitGTK, not Safari.
#   web_room_show.sh     three runs in a row; FM_WEB_RUNS and FM_ROOM_SECONDS change them
# Needs freemixd, freemix-cli and freemix-web-probe in $FM_BIN, ffmpeg and python3.
FM_WEB_SERVER=daemon FM_WEB_BROWSER="${FM_WEB_BROWSER:-chromium}"
. tools/e2e/web_lib.sh
web_install ffmpeg ffmpeg
case "$FM_WEB_BROWSER" in
firefox) web_install firefox-esr firefox-esr ;;
webkit)
    web_install WebKitWebDriver webkitgtk-webdriver libwebkit2gtk-4.1-0 ca-certificates
    web_install xvfb-run xvfb xauth
    export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11
    export FM_WEB_WRAP="xvfb-run -a"
    # WebKit keeps the sign-in only over HTTPS. The daemon's root is trusted in a mount namespace, so this machine's trust stays as it is.
    export FM_ROOM_TLS=1
    exec unshare -m sh -c 'mount --make-rprivate / && . tools/e2e/web_lib.sh && web_runs "${FM_WEB_RUNS:-3}" web_room_show' ;;
esac
web_runs "${FM_WEB_RUNS:-3}" web_room_show
