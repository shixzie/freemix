#!/bin/sh
# The layout and the guidance of the gateway pages in Firefox and in WebKitGTK, against the real freemixd.
#   web_engines.sh     three runs each; FM_WEB_RUNS changes that, FM_WEB_ENGINES="firefox webkit" what is tried
# WebKitGTK is the nearest thing here to Safari and is not Safari. Its root is trusted only inside a mount namespace.
# Needs freemixd, freemix-cli, freemix-verify and freemix-web-probe in $FM_BIN.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
work="$FM_WORK" lacking=""
# What one engine lacks does not keep the other from being judged. Its NEEDS line is said again at the end.
said() { "$@" >"$work/said" 2>&1 && code=0 || code=$?; cat "$work/said"; [ "$code" != 77 ] || lacking="$(sed -n 's/^NEEDS //p' "$work/said" | tail -1)"; [ "$code" = 0 ] || [ "$code" = 77 ] || exit "$code"; }
webkit_tools() (
    FM_WORK="$work/install"; mkdir -p "$FM_WORK"; . tools/e2e/web_lib.sh
    web_install WebKitWebDriver webkitgtk-webdriver libwebkit2gtk-4.1-0 ca-certificates
    web_install xvfb-run xvfb xauth
    web_install xdotool xdotool
)
for engine in ${FM_WEB_ENGINES:-firefox webkit}; do
    export FM_WEB_BROWSER="$engine"
    if [ "$engine" = webkit ]; then
        said webkit_tools
        [ "$code" = 0 ] || continue
        export WEBKIT_DISABLE_SANDBOX_THIS_IS_DANGEROUS=1 WEBKIT_DISABLE_COMPOSITING_MODE=1 LIBGL_ALWAYS_SOFTWARE=1 GDK_BACKEND=x11
        export FM_WEB_WRAP="unshare -m --propagation private xvfb-run -a" FM_WEB_OWN_MOUNTS=1
        # WebKit keeps a Secure cookie over HTTPS only, also from this machine.
        export FM_WEB_SERVER=daemon-tls
    fi
    for script in ${FM_WEB_SCRIPTS:-catalogs_layout_daemon web_guidance_daemon}; do
        export FM_WORK="$work/$engine-$script"
        mkdir -p "$FM_WORK"
        said sh "tools/e2e/$script.sh"
    done
done
[ -z "$lacking" ] || { echo "NEEDS $lacking"; exit 77; }
echo "PASS web_engines"
