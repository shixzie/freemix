#!/bin/sh
# A real headless Chromium against freemix-rtc-probe, over loopback only.
#   rtc_chromium.sh       five clean echo runs, then H.264, then loss, then the
#                         FFmpeg bridge each way and both at once
# Needs freemix-rtc-probe in $FM_BIN and chromium and ffmpeg. Evidence of one browser on one machine.
set -eu
: "${FM_BIN:?}" "${FM_WORK:?}"
RUNS="${FM_RTC_RUNS:-5}"
PROBE_PID=""
CHROME_PID=""
stop() {
    [ -z "$CHROME_PID" ] || kill "$CHROME_PID" 2>/dev/null || true
    [ -z "$PROBE_PID" ] || kill "$PROBE_PID" 2>/dev/null || true
    [ -z "$CHROME_PID" ] || wait "$CHROME_PID" 2>/dev/null || true
    [ -z "$PROBE_PID" ] || wait "$PROBE_PID" 2>/dev/null || true
    CHROME_PID=""; PROBE_PID=""
}
trap stop EXIT
trap 'exit 1' INT TERM
for tool in chromium python3 ffmpeg; do command -v "$tool" >/dev/null || { echo "FAIL $tool is missing"; exit 1; }; done
python3 -B tools/e2e/chromium_start.py --place || exit 77
[ -x "$FM_BIN/freemix-rtc-probe" ] || { echo "FAIL freemix-rtc-probe is not built"; exit 1; }
chromium --version

# run NAME SECONDS QUERY PROBE-ARGS...: leaves $FM_WORK/NAME.out
run() {
    name="$1"; seconds="$2"; query="$3"; shift 3
    port=$(python3 -c 'import socket;s=socket.socket();s.bind(("127.0.0.1",0));print(s.getsockname()[1])')
    "$FM_BIN/freemix-rtc-probe" --http "$port" --seconds $((seconds + 40)) --show-sdp "$@" >"$FM_WORK/$name.out" 2>"$FM_WORK/$name.err" &
    PROBE_PID=$!
    i=0
    until grep -q '^probe: http' "$FM_WORK/$name.err"; do i=$((i + 1)); [ $i -lt 100 ] || { echo "FAIL $name: probe did not start"; cat "$FM_WORK/$name.err"; return 1; }; sleep 0.1; done
    python3 -B tools/e2e/chromium_start.py "$name" --headless=new --no-sandbox --disable-gpu --no-first-run --disable-extensions \
        --use-fake-device-for-media-stream --use-fake-ui-for-media-stream --autoplay-policy=no-user-gesture-required \
        "http://127.0.0.1:$port/?seconds=$seconds&$query" >"$FM_WORK/$name.chrome" 2>&1 &
    CHROME_PID=$!
    code=0; wait "$PROBE_PID" || code=$?
    PROBE_PID=""
    stop
    rm -rf "$FM_WORK/$name.profile" "$FM_WORK/$name.home"
    [ "$code" -eq 0 ] || { echo "FAIL $name: probe exit $code"; tail -5 "$FM_WORK/$name.out"; head -c 20000 "$FM_WORK/$name.err"; tail -15 "$FM_WORK/$name.chrome"; return 1; }
}
judge() { python3 -I tools/e2e/rtc_judge.py "$FM_WORK/$1.out" "$1" "$2" || { grep "^probe:" "$FM_WORK/$1.err"; return 1; }; }

bad=0
n=1
while [ "$n" -le "$RUNS" ]; do
    { run "echo-$n" 10 media=both && judge "echo-$n" echo; } || bad=$((bad + 1))
    n=$((n + 1))
done
{ run h264 10 media=both --codec h264 && judge h264 echo; } || bad=$((bad + 1))
{ run loss 15 media=both --drop-in 5 --drop-out 5 && judge loss loss; } || bad=$((bad + 1))
for codec in vp8 h264; do
    { run "decode-$codec" 10 media=both --mode decode --codec $codec && judge "decode-$codec" decode; } || bad=$((bad + 1))
    { run "source-$codec" 10 media=none --mode source --codec $codec && judge "source-$codec" source; } || bad=$((bad + 1))
done
{ run studio 15 media=both --mode studio && judge studio studio; } || bad=$((bad + 1))
{ run studio-loss 15 media=both --mode studio --drop-in 5 --drop-out 5 && judge studio-loss studio; } || bad=$((bad + 1))
# The daemon's own page script against its lobby, links and worker; then the same without WebRTC.
python3 -I - apps/freemixd/guest_media_script.blood "$FM_WORK" <<'P'
import sys
text = open(sys.argv[1]).read()
for name, file in (("GUEST_MEDIA_SCRIPT", "script.js"), ("GUEST_AUDIO_SCRIPT", "audio.js")):
    start = text.index('r##"', text.index(name + ": str")) + 4
    open(sys.argv[2] + "/" + file, "w").write(text[start:text.index('"##', start)])
P
page="--mode lobby --script $FM_WORK/script.js --worklet $FM_WORK/audio.js"
{ run lobby 18 media=both $page && judge lobby lobby; } || bad=$((bad + 1))
{ run lobby-https 18 media=both $page --no-rtc && judge lobby-https https; } || bad=$((bad + 1))
# The page's requests get stuck 1 s after the first answer and the call goes on: the lobby's patience is 15 s, and the page's own 10. Nobody
# can tell this page of the removal, so it notices 10 s after the last packet, and
# has 12 s more for that on a slow machine.
{ run lobby-stuck 46 "media=both&stuck=1" $page --remove-at 24 && judge lobby-stuck stuck; } || bad=$((bad + 1))
[ "$bad" -eq 0 ] || { echo "FAIL $bad run(s)"; exit 1; }
echo "PASS all runs"
