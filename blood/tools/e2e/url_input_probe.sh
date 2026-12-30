#!/bin/sh
# Which network inputs FFmpeg opens from a script on stdin, so that no address is on its command line.
# Loopback servers only. Prints one line for each protocol.
set -u
here="$PWD/tools/e2e"
cd "$FM_WORK"
pids=
trap 'kill $pids 2>/dev/null' EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
ff="ffmpeg -nostdin -v error -y"
$ff -f lavfi -i testsrc=size=160x90:rate=25:duration=6 -f lavfi -i sine=frequency=440:duration=6 \
  -c:v libx264 -g 25 -pix_fmt yuv420p -c:a aac -f mpegts all.ts
mkdir -p key-SECRET/lo key-SECRET/hi
$ff -i all.ts -c copy -f hls -hls_time 1 -hls_list_size 0 -hls_playlist_type vod key-SECRET/hi/i.m3u8
$ff -i all.ts -c copy -f hls -hls_time 1 -hls_list_size 0 -hls_playlist_type vod key-SECRET/lo/i.m3u8
printf '#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=160x90\nhi/i.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100000,RESOLUTION=160x90\nlo/i.m3u8\n' > key-SECRET/master.m3u8
printf "ffconcat version 1.0\nfile 'http://127.0.0.1:18080/key-SECRET/lo/i.m3u8'\n" > key-SECRET/evil.txt
cp all.ts key-SECRET/plain.ts
python3 -m http.server 18080 --bind 127.0.0.1 2>http.log >/dev/null &
pids="$pids $!"
python3 "$here/rtsp_loopback.py" 18554 all.ts 2>rtsp.log >/dev/null &
pids="$pids $!"
sleep 1
F="rtsp,rtp,sdp,flv,live_flv,mpegts,hls,mov,mp4,matroska,webm,mp3,aac,ac3,eac3,ogg,flac,wav,webvtt"
try() { # name url protocols options
  t0=$(date +%s%N)
  printf "ffconcat version 1.0\nfile '%s'\noption format_whitelist '%s'\noption protocol_whitelist '%s'\n${4:-}" "$2" "$F" "$3" |
    timeout --foreground 25 ffmpeg -hide_banner -loglevel error -protocol_whitelist "pipe,$3" -format_whitelist "concat,$F" -safe 0 -f concat -i pipe:0 \
      -map 0:V:0 -fps_mode passthrough -f rawvideo -pix_fmt rgba pipe:1 -map 0:a:0 -f f32le "$1.pcm" 2>"$1.err" >"$1.rgba"
  code=$?; t1=$(date +%s%N)
  echo "$1 exit=$code frames=$(( $(stat -c %s $1.rgba) / 57600 )) sound=$(( $(stat -c %s $1.pcm 2>/dev/null || echo 0) / 4 )) ms=$(( (t1-t0)/1000000 )) err=$(head -c 300 $1.err | tr '\n' '|')"
}
H=http,https,tls,tcp,crypto
try file http://127.0.0.1:18080/key-SECRET/plain.ts $H
: > http.log
try hls http://127.0.0.1:18080/key-SECRET/hi/i.m3u8 $H
: > http.log
try master http://127.0.0.1:18080/key-SECRET/master.m3u8 $H
echo "master fetched hi=$(grep -c 'hi/.*ts' http.log) lo=$(grep -c 'lo/.*ts' http.log)"
: > http.log
timeout --foreground 25 ffmpeg -v error -i http://127.0.0.1:18080/key-SECRET/master.m3u8 -map 0:V:0 -f null - -map 0:a:0 -f null -
echo "direct master fetched hi=$(grep -c 'hi/.*ts' http.log) lo=$(grep -c 'lo/.*ts' http.log)"
try nested http://127.0.0.1:18080/key-SECRET/evil.txt $H
try rtsp_tcp rtsp://127.0.0.1:18554/key-SECRET rtsp,rtp,udp,tcp "option rtsp_transport tcp\n"
try rtsp_auto rtsp://127.0.0.1:18554/key-SECRET rtsp,rtp,udp,tcp
tail -4 rtsp.log
timeout --foreground 30 $ff -re -i all.ts -c copy -bsf:a aac_adtstoasc -f flv -listen 1 rtmp://127.0.0.1:19350/live/key-SECRET 2>rtmp.err >/dev/null &
pids="$pids $!"; sleep 1
try rtmp rtmp://127.0.0.1:19350/live/key-SECRET rtmp,tcp; head -c 300 rtmp.err
(sleep 1; exec timeout 20 $ff -re -i all.ts -c copy -f mpegts 'udp://127.0.0.1:18999?pkt_size=1316') >/dev/null 2>&1 &
pids="$pids $!"
printf "ffconcat version 1.0\nfile 'udp://127.0.0.1:18999'\n" | timeout --foreground 12 ffmpeg -v error -protocol_whitelist pipe,udp -format_whitelist concat,mpegts -safe 0 -f concat -i pipe:0 -map 0:V:0 -t 3 -f rawvideo -pix_fmt rgba udp.rgba 2>udp.err; echo "udp exit=$? frames=$(( $(stat -c %s udp.rgba)/57600 )) $(head -c 200 udp.err)"
# A certificate nobody vouches for must be refused, for the address itself and for a playlist's segments.
openssl req -x509 -newkey rsa:2048 -nodes -keyout k.pem -out c.pem -days 2 -subj /CN=127.0.0.1 -addext subjectAltName=IP:127.0.0.1 2>/dev/null
openssl s_server -accept 18443 -cert c.pem -key k.pem -WWW -quiet >/dev/null 2>&1 &
pids="$pids $!"; sleep 1
try tls_open https://127.0.0.1:18443/key-SECRET/plain.ts https,tls,tcp,crypto
try tls_checked https://127.0.0.1:18443/key-SECRET/plain.ts https,tls,tcp,crypto "option tls_verify 1\n"
SSL_CERT_FILE="$PWD/c.pem" try tls_known https://127.0.0.1:18443/key-SECRET/plain.ts https,tls,tcp,crypto "option tls_verify 1\n"
for f in key-SECRET/lo/*.ts; do sed -i "s#^$(basename $f)#https://127.0.0.1:18443/$f#" key-SECRET/lo/i.m3u8; done
try tls_segments http://127.0.0.1:18080/key-SECRET/lo/i.m3u8 $H "option tls_verify 1\n"
timeout --foreground 20 ffmpeg -v error -tls_verify 1 -i http://127.0.0.1:18080/key-SECRET/lo/i.m3u8 -map 0:V:0 -f null - 2>&1 | head -3; echo "direct tls_segments done"
