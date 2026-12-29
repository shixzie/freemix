#!/bin/sh
# VJ-010. Independent RGBA producer and consumer on a private Linux desktop.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemixd
need_binary freemix-cli
need_binary freemix-desktop
NO_PULSE=1
install_desktop dbus pipewire pipewire-bin wireplumber gstreamer1.0-pipewire gstreamer1.0-tools gstreamer1.0-plugins-base gstreamer1.0-plugins-good
need python3 gst-launch-1.0 pw-dump timeout
# The desktop helper and libpipewire both prefer this over XDG_RUNTIME_DIR.
unset PIPEWIRE_RUNTIME_DIR
start_session
timeout --foreground -k 8s 200s /usr/bin/python3 -B -u tools/e2e/pipewire_texture.py || {
    tail -n 12 "$FM_WORK"/texture-*.log "$FM_WORK"/daemon1.log >&2 2>/dev/null || true
    fail "shared video through the device bridge"
}
pass "pipewire_texture"
