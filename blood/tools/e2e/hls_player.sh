#!/bin/sh
# hls.js in a real Chromium plays an adaptive ladder and a plain HLS stream while the show is killed and launched
# again three times. No fatal error may come, both must play to the end, and every version of every playlist must
# keep the rules in hls_rules.py. Apple's mediastreamvalidator is not part of this: it runs only on macOS.
# Needs the built freemixd and freemix-cli, ffmpeg with libx264, chromium, python3 and network access for hls.js.
#   HLS_ROUNDS=1   HLS_KILLS=3
. tools/e2e/lib.sh
need ffmpeg ffprobe python3 curl chromium
need_binary freemixd
need_binary freemix-cli
python3 -B tools/e2e/chromium_start.py --place || exit 77
hls=1.7.5
curl -sSfL -m 120 -o "$FM_WORK/hls.tgz" "https://registry.npmjs.org/hls.js/-/hls.js-$hls.tgz" || fail "cannot fetch hls.js"
echo "abcddc768851c45d70afb3edade9b3e5a2307e2d8380232446b0d51073e1a14e  $FM_WORK/hls.tgz" | sha256sum -c - >/dev/null 2>&1 || fail "hls.js is not the release we know"
mkdir "$FM_WORK/hlsjs"
tar xzf "$FM_WORK/hls.tgz" -C "$FM_WORK/hlsjs" package/dist/hls.min.js || fail "cannot unpack hls.js"
i=0
while [ "$i" -lt "${HLS_ROUNDS:-1}" ]; do
    i=$((i + 1))
    mkdir "$FM_WORK/round$i"
    python3 -B -u tools/e2e/hls_player.py "$FM_WORK/round$i" "$FM_WORK/hlsjs/package/dist/hls.min.js" "${HLS_KILLS:-3}" || fail "hls.js over restarts, round $i"
    pass "hls.js $hls played both streams over ${HLS_KILLS:-3} kills to their end, round $i"
done
