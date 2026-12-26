#!/bin/sh
# Inside a fresh container: proves that the image has what the scripts need, by using it.   selftest.sh BLOOD_DIR
tree=${1:?usage: selftest.sh BLOOD_DIR}
bad=0; W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
export XDG_RUNTIME_DIR="$W" HOME=/root PATH="/root/.blood/bin:/root/fm/bin:$PATH"
ok() { echo "PASS $1"; }
no() { echo "FAIL $1"; bad=1; [ ! -s "$W/log" ] || tail -n 5 "$W/log" | cut -c1-300; }
try() { what=$1; shift; : >"$W/log"; if timeout 120 "$@" >"$W/log" 2>&1; then ok "$what"; else no "$what"; fi; }

try "blood is 0.0.23" sh -c 'blood --version | grep -q "0\.0\.23"'
try "bandage is 0.1.0" sh -c 'bandage --version | grep -q "0\.1\.0"'
try "one LLVM only, as tools/package/build.sh wants" sh -c 'v=$(clang -dumpversion | cut -d. -f1); ! ls /usr/bin | sed -n "s/^\(clang\|ld\.lld\)-\([0-9][0-9]*\)$/\2/p" | grep -vqx "$v"'
if python3 -P /opt/fm/needs.py "$tree"; then ok "every package the scripts name is installed"; else no "packages"; fi

printf 'int main(void){return 0;}\n' >"$W/a.c"
try "clang and lld make a program that runs" sh -c "clang -fuse-ld=lld -o $W/a $W/a.c && $W/a"
try "Chromium draws a page" sh -c "chromium --headless --no-sandbox --disable-gpu --user-data-dir=$W/c --screenshot=$W/p.png --window-size=320,180 'data:text/html,<body style=background:red>' && [ \"\$(ffmpeg -v error -i $W/p.png -vf scale=1:1 -f rawvideo -pix_fmt rgb24 - | od -An -tu1 | tr -s ' ')\" = ' 254 0 0' -o \"\$(ffmpeg -v error -i $W/p.png -vf scale=1:1 -f rawvideo -pix_fmt rgb24 - | od -An -tu1 | tr -s ' ')\" = ' 255 0 0' ]"
try "Firefox answers" firefox-esr --version
try "the Vulkan software driver answers" sh -c 'vulkaninfo --summary | grep -qi llvmpipe'
try "an X server starts" sh -c 'Xvfb :93 -screen 0 320x180x24 & p=$!; n=0; until DISPLAY=:93 xdpyinfo; do n=$((n+1)); [ $n -lt 50 ] || exit 1; sleep 0.1; done; kill $p'
try "PipeWire starts on a bus of its own" dbus-run-session -- sh -c 'pipewire & p=$!; n=0; until pw-cli info 0; do n=$((n+1)); [ $n -lt 50 ] || exit 1; sleep 0.1; done; kill $p'
try "FFmpeg encodes H.264 and AAC" ffmpeg -v error -f lavfi -i testsrc=d=1 -f lavfi -i sine=d=1 -c:v libx264 -c:a aac -y "$W/a.mp4"
try "a kernel module loads and unloads" sh -c 'grep -q "^snd_seq_dummy " /proc/modules && exit 0; modprobe snd-seq-dummy && grep -q "^snd_seq_dummy " /proc/modules && modprobe -r snd-seq-dummy'
try "/dev/kvm and /dev/net/tun are here" sh -c '[ -c /dev/kvm ] && [ -c /dev/net/tun ]'
try "a tun device receives what is sent to it (no firewall of the machine in between)" python3 -P - <<'P'
import fcntl, os, select, socket, struct, subprocess
fd = os.open("/dev/net/tun", os.O_RDWR)
fcntl.ioctl(fd, 0x400454CA, struct.pack("16sH", b"fmself0", 0x1001))
subprocess.run("ip addr add 198.18.77.1/30 dev fmself0 && ip link set fmself0 up", shell=True, check=True)
udp = socket.socket(socket.AF_INET, socket.SOCK_DGRAM); udp.bind(("198.18.77.1", 5999)); udp.settimeout(3)
body = struct.pack("!HHHH", 4000, 5999, 13, 0) + b"hello"
head = struct.pack("!BBHHHBBH4s4s", 0x45, 0, 20 + len(body), 1, 0, 64, 17, 0, socket.inet_aton("198.18.77.2"), socket.inet_aton("198.18.77.1"))
total = sum(struct.unpack("!10H", head)); total = (total & 0xFFFF) + (total >> 16); total = ~((total & 0xFFFF) + (total >> 16)) & 0xFFFF
os.write(fd, head[:10] + struct.pack("!H", total) + head[12:] + body)
assert udp.recv(99) == b"hello"
P

export FM_IMAGE_STRICT=1
try "asking apt-get for what is here succeeds without the network" sh -c 'apt-get update -qq && apt-get -o DPkg::Lock::Timeout=180 install -y -qq --no-install-recommends strace ffmpeg'
apt-get install -y cowsay >"$W/log" 2>&1; code=$?
if [ "$code" = 100 ] && grep -q '^IMAGE LACKS cowsay' "$W/log"; then ok "asking for what is not here fails and says so"; else no "a missing package was not refused (exit $code)"; fi
rm -f /opt/fm/lacked
try "pip installs from the image's wheels only" sh -c "python3 -m pip install -q --target $W/py python-pptx mido==1.3.3 timecode==1.4.1 python-rtmidi==1.5.8 mcp==2.4.1 && PYTHONPATH=$W/py python3 -c 'import pptx, mido, timecode, rtmidi, mcp'"
try "OpenTimelineIO installs into an environment of its own" sh -c "python3 -m venv $W/v && $W/v/bin/pip install -q --only-binary :all: --require-hashes -r $tree/tools/e2e/otio_requirements.txt && $W/v/bin/python3 -c 'import opentimelineio'"
try "the packages of this tree's package.lock are in the image" sh -c "[ -d /opt/fm/deps/\$(sha256sum <$tree/package.lock | cut -d' ' -f1)/pkgs ]"

# `pkg fetch` is content with less than `check` (image 5), so both are asked. pkgs/_deps names every package of the lock file.
try "those packages are enough without the network" sh -c "mkdir -p $W/cache/v1 $W/deps && cp -a /opt/fm/deps/*/pkgs $W/cache/v1/ && cp -R $tree/. $W/deps/ && cd $W/deps && export BLOOD_CACHE_DIR=$W/cache && unshare -n blood check --db $W/deps.db pkgs/_deps && unshare -n blood pkg fetch"
try "a version that is not here is refused, not downloaded" sh -c "! BLOOD_TOOLCHAIN=0.0.19 blood --version && [ \"\$(ls /root/.blood/toolchains)\" = v0.0.23 ]"

# The job server as machines start it: a script job that passes, one that fails, and a wrong key.
mkdir -p /run/fm "$W/up/blood"; cp -R "$tree/." "$W/up/blood/"
echo 'echo ran in $(basename "$PWD")' >"$W/up/blood/tools/e2e/good.sh"; echo 'exit 7' >"$W/up/blood/tools/e2e/bad.sh"
tar -cf - -C "$W/up" blood | zstd -q >"$W/up.tar.zst"
try "the job server starts" sh -c 'head -c 24 /dev/urandom | od -An -tx1 | tr -d " \n" | /opt/fm/serve.sh --dev 3'
try "the job server runs scripts, reports their exit codes, and refuses a wrong key" python3 -P - "$W/up.tar.zst" <<'P'
import json, sys, time, urllib.error, urllib.request
key, body = open("/run/fm/keys").read().strip(), open(sys.argv[1], "rb").read()
def ask(path, data=None, key=key):
    return json.load(urllib.request.urlopen(urllib.request.Request("http://127.0.0.1:8792" + path, data, {"X-Fm-Key": key}), timeout=30))
for name, code in (("good", 0), ("bad", 7)):
    job = ask("/run?slot=selftest&mode=script&pkgs=tools/e2e/%s.sh" % name, body)["job"]
    for _ in range(200):
        said = ask("/job/" + job)
        if said["code"] is not None:
            break
        time.sleep(0.1)
    assert said["code"] == code, said
    assert name == "bad" or "ran in blood" in said["output"], said
try:
    ask("/health", key="x" * 48)
    sys.exit("a wrong key was taken")
except urllib.error.HTTPError as error:
    assert error.code == 403
P
pkill -f /opt/fm/jobserver.py; rm -rf /run/fm/keys /root/ws/selftest

# Nothing of the account may be inside. Only names are looked at, never contents.
found=$(find / -xdev \( -path /proc -o -path /sys -o -path /dev -o -path "$W" \) -prune -o -type f \( -name .git-credentials -o -name .netrc -o -name 'id_rsa' -o -name 'id_ed25519' -o -path '*/gh/hosts.yml' -o -path '*/.claude/*' -o -path '*/.codex/*' -o -path '/root/fm/key' -o -path '*/boat/config.json' \) -print 2>/dev/null)
[ -z "$found" ] && ok "no login or key file in the container" || { echo "$found"; no "login files"; }
if env | cut -d= -f1 | grep -qiE 'token|secret|api_?key|fm_key'; then no "an environment variable is named like a secret"; else ok "no secret in the environment"; fi
[ ! -e /host ] && ok "the machine's home folder is not mounted" || no "/host exists"
echo "IMAGE $(cat /opt/fm/image-id), $(wc -l </opt/fm/packages.lock) packages, $(nproc) CPUs, kernel $(uname -r)"
[ "$bad" = 0 ] && echo "SELFTEST ok" || echo "SELFTEST FAILED"
exit "$bad"
