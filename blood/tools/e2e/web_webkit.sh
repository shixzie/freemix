#!/bin/sh
# Tally, title preview and Cut in WebKitGTK's MiniBrowser against the real freemixd over HTTPS. The nearest thing here to iOS Safari,
# and not Safari. The daemon's root is trusted only inside a mount namespace, so this machine's own trust stays as it is.
FM_WEB_SERVER=daemon-tls FM_WEB_BROWSER=webkit
. tools/e2e/web_lib.sh
web_install WebKitWebDriver webkitgtk-webdriver libwebkit2gtk-4.1-0 ca-certificates
web_install xvfb-run xvfb xauth
export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11
export FM_WEB_WRAP="xvfb-run -a"
unshare -m sh -c 'mount --make-rprivate / && FM_WEB_SERVER=daemon-tls && FM_WEB_BROWSER=webkit && . tools/e2e/web_lib.sh &&
    web_runs '"${FM_WEB_RUNS:-3}"' web_webkit_story'
