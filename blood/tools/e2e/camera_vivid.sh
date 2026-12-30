#!/bin/sh
# IN-001: the real daemon with cameras that the kernel plays itself (`vivid`, its test driver for video). One camera lists a range
# of sizes, the other sends interlaced pictures. Both are admitted while the daemon runs, with a format and a scan mode.
# Loads a kernel module, so it asks for consent: FM_E2E_SUDO_MODULE=1, and `sudo -n`. The module is removed on every way out but
# SIGKILL; then `sudo modprobe -r vivid` does it. A vivid that is loaded already is somebody else's: the script ends.
# The size and the format are read back from the driver. The RATE is judged only by the daemon's log line: `vivid` sends HDMI at
# its own rate, whatever is asked.
# The daemon finds cameras with `v4l2-ctl`. Without it only FFmpeg meets the driver, and the script ends with NEEDS.
. tools/e2e/lib.sh
need python3 ffmpeg
need_binary freemixd; need_binary freemix-cli
[ "${FM_E2E_SUDO_MODULE:-}" = 1 ] || lacks "consent to load a kernel module: FM_E2E_SUDO_MODULE=1"
command -v modprobe >/dev/null 2>&1 && sudo -n true 2>/dev/null || lacks "root through \`sudo -n\`, and modprobe"
modinfo vivid >/dev/null 2>&1 || lacks "the module vivid of the kernel $(uname -r)"
[ ! -d /sys/module/vivid ] || fail "vivid is loaded already, and not by this script"
ffmpeg -hide_banner -devices 2>/dev/null | grep -q 'v4l2' || lacks "an FFmpeg that reads cameras (v4l2); $(command -v ffmpeg) does not"

LOADED=""
RUN=""
unload() {
    code=$?
    trap - EXIT
    trap '' HUP INT TERM
    # The judge ends its daemon and what that started. While one of them has a camera open, the module stays.
    # run_all.py kills everything 15 s after its TERM: the judge gives its daemon 4 s then, and the tries below take about 8.
    if [ -n "$RUN" ]; then kill -TERM "$RUN" 2>/dev/null || true; wait "$RUN" 2>/dev/null || true; fi
    if [ -n "$LOADED" ]; then
        tries=0
        while [ -d /sys/module/vivid ] && [ "$tries" -lt 30 ]; do
            sudo -n modprobe -r vivid 2>"$FM_WORK/unload.err" || true
            [ ! -d /sys/module/vivid ] || sleep 0.2
            tries=$((tries + 1))
        done
        if [ -d /sys/module/vivid ]; then
            echo "FAIL vivid is STILL LOADED: $(cat "$FM_WORK/unload.err"). Run: sudo modprobe -r vivid" >&2
            code=1
        else echo "vivid is removed"; fi
    fi
    exit "$code"
}
trap unload EXIT
# A closed terminal ends sh without the EXIT trap unless HUP has one of its own.
trap 'exit 129' HUP
trap 'exit 130' INT
trap 'exit 143' TERM

# Two cameras with one input each and nothing else: HDMI (3) and S-Video (2). ccs_cap_mode 4: the driver scales, so it takes any size.
LOADED=1
sudo -n modprobe vivid n_devs=2 node_types=0x1,0x1 num_inputs=1,1 input_types=0x3,0x2 ccs_cap_mode=4,4 || fail "the kernel does not load vivid"
RANGE=""; WOVEN=""
tries=0
while [ -z "$RANGE" ] || [ -z "$WOVEN" ]; do
    for d in /sys/class/video4linux/video*; do
        [ -r "$d/name" ] || continue
        case "$(cat "$d/name")" in vivid-000-vid-cap) RANGE="/dev/${d##*/}" ;; vivid-001-vid-cap) WOVEN="/dev/${d##*/}" ;; esac
    done
    tries=$((tries + 1))
    [ "$tries" -lt 50 ] || fail "vivid made no two cameras: $(cat /sys/class/video4linux/*/name 2>/dev/null | tr '\n' ' ')"
    sleep 0.1
done
for n in "$RANGE" "$WOVEN"; do
    tries=0
    while [ ! -c "$n" ]; do tries=$((tries + 1)); [ "$tries" -lt 50 ] || fail "$n did not appear"; sleep 0.1; done
done
if command -v udevadm >/dev/null 2>&1; then udevadm settle --timeout=5 || true; fi
# The nodes are the module's, and go with it.
sudo -n chown "$(id -u)" "$RANGE" "$WOVEN"

echo "VERSIONS kernel $(uname -r), $(ffmpeg -version | head -1)"
python3 -I tools/e2e/camera_vivid.py "$FM_BIN" "$FM_WORK" "$RANGE" "$WOVEN" &
RUN=$!
code=0
wait "$RUN" || code=$?
RUN=""
[ "$code" != 77 ] || lacks_packages v4l-utils
[ "$code" = 0 ] || fail "camera_vivid: see above"
pass "a camera with a range of sizes and an interlaced one, through the daemon"
