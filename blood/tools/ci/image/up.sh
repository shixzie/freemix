#!/bin/sh
# On the machine: a fresh job container from the image, with the job servers on 127.0.0.1:8791 and 8792.
#   up.sh [BUILD_FLAGS] [MOST]      default "--dev" 3; MOST 1 for a timing machine: never two jobs at once
# The key is read from /home/user/fm/key and that file is deleted. Run it again after every resume.
set -eu
flags=${1---dev} most=${2:-3}
H=/home/user/fm; key=$H/key
[ -s "$key" ] || { echo "up.sh: put the pool's key into $key first" >&2; exit 2; }
for f in .config/gh/hosts.yml .git-credentials .codex/auth.json .claude/.credentials.json; do
    [ ! -e "/home/user/$f" ] || { echo "up.sh: this machine holds a login (~/$f). Make it with --no-env" >&2; exit 3; }
done
# The base image holds a config file of the boat tool without a key, so the tool itself is asked.
! boat --no-update list --json >/dev/null 2>&1 || { echo "up.sh: the boat tool is signed in on this machine. Make it with --no-env" >&2; exit 3; }
# The image comes from our own file: see build.sh.
n=0; until docker info >/dev/null 2>&1; do n=$((n + 1)); [ "$n" -lt 120 ] || { echo "up.sh: Docker does not answer" >&2; exit 1; }; sleep 1; done
docker image inspect "$(cat $H/image)" >/dev/null 2>&1 || { (cd $H && sha256sum -c --quiet image.sum && docker load -q -i image.tar) >/dev/null || { echo "up.sh: the image cannot be loaded" >&2; exit 1; }; }
# Swap lies in a folder that no snapshot saves.
S=/home/user/.cache/fm-swap; mkdir -p /home/user/.cache
swapon --show=NAME --noheadings | grep -qx "$S" || { sudo fallocate -l 16G "$S"; sudo chmod 600 "$S"; sudo mkswap "$S" >/dev/null; sudo swapon "$S"; }
mtu=$(cat "/sys/class/net/$(ip route show default | sed -n 's/.* dev \([^ ]*\).*/\1/p' | head -1)/mtu")
docker network inspect fm >/dev/null 2>&1 || docker network create --subnet 10.201.0.0/24 -o com.docker.network.driver.mtu="$mtu" fm >/dev/null
start() {
    docker run -d --init --name fm --network fm --privileged --restart unless-stopped --label dev.boat.restore-restart=manual --shm-size 2g --tmpfs /run/fm:mode=700 -p 127.0.0.1:8791:8791 -p 127.0.0.1:8792:8792 \
        -v fmroot:/root -v /dev:/dev -v /lib/modules:/lib/modules:ro "$(cat $H/image)" >/dev/null 2>$H/run.log
}
# After a resume the provider makes the old container again, at a moment of its own: it may come between these two commands, so they are repeated.
# The label keeps the provider from restarting the new one while it restores volumes.
n=0; until docker rm -f fm >/dev/null 2>&1; start; do n=$((n + 1)); [ "$n" -lt 12 ] || { cat $H/run.log >&2; exit 1; }; sleep 5; done
# Newer than the image: the job server that machine.sh sent along, and Blood releases (`VERSION SHA256` on a line) next to the image's own.
if [ -s $H/jobserver.py ]; then docker cp -q $H/jobserver.py fm:/opt/fm/jobserver.py; fi
if [ -s $H/toolchains ]; then
    docker cp -q $H/toolchain.sh fm:/opt/fm/toolchain.sh
    while read -r version sum; do docker exec fm sh /opt/fm/toolchain.sh "$version" "$sum" </dev/null; done <$H/toolchains
fi
docker exec -i fm sh /opt/fm/serve.sh "$flags" "$most" <"$key"
rm -f "$key"
