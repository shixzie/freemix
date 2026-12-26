#!/bin/sh
# Builds image NUMBER on a fresh machine without any login, tests it, and saves the machine as the snapshot fm-ci-build-NUMBER.
#   tools/ci/image/build.sh NUMBER OUT_DIR [MACHINE]     run from blood/; needs the `boat` CLI. Lock files and the log go to OUT_DIR.
#   With MACHINE it goes on with a machine that is already there (after a failure). The machine is deleted once the snapshot is ready.
# One start, one `default` machine. A snapshot that exists is never replaced.
set -eu
number=${1:?usage: build.sh NUMBER OUT_DIR [MACHINE]} out=${2:?} id=${3:-}
here=tools/ci/image; name=fm-ci-build-$number; image=freemix-ci:$number
[ -f $here/Dockerfile ] && [ -f package.lock ] || { echo "build.sh: run it from blood/" >&2; exit 2; }
grep -q "^## $number " $here/CHANGELOG.md || { echo "build.sh: CHANGELOG.md has no section $number" >&2; exit 2; }
saved() { boat snapshots --limit 1 --json | python3 -I -c 'import json,sys; print(next((n["status"] for n in json.load(sys.stdin)["named"] if n["name"]==sys.argv[1]),"none"))' "$name"; }
[ "$(saved)" = none ] || { echo "build.sh: snapshot $name exists; take the next number" >&2; exit 2; }
mkdir -p "$out"
# `boat exec` writes JSON frames when its output is no terminal: plain.py turns them back into the output and the exit code.
on() { boat exec "$id" --stream --json --timeout "$1" -- "$2" | python3 -I $here/plain.py; }
put() { boat files put "$id" "$1" "$2" >"$W/put" 2>&1 || { cat "$W/put" >&2; echo "build.sh: upload failed; machine $id is still there" >&2; exit 1; }; }

W=$(mktemp -d); trap 'rm -rf "$W"' EXIT
mkdir -p "$W/context/lock/pkgs" "$W/context/lock/apps"
cp $here/* "$W/context/"; cp workspace.blood package.lock "$W/context/lock/"; cp -R pkgs/_deps "$W/context/lock/pkgs/"
for f in pkgs/*/package.blood apps/*/package.blood vendor/*/package.blood; do mkdir -p "$W/context/lock/${f%/*}"; cp "$f" "$W/context/lock/$f"; done   # The lock file is judged against all of them.
COPYFILE_DISABLE=1 tar --no-xattrs -czf "$W/context.tgz" -C "$W" context
COPYFILE_DISABLE=1 tar --no-xattrs --exclude ./.blood --exclude ./dist -czf "$W/tree.tgz" package.lock workspace.blood pkgs apps vendor tools

if [ -z "$id" ]; then
    boat new --no-env --type default --ttl 7200 --inbound open --name "fm-ci-image-$number" --label project=freemix-ci --label role=image --json >"$W/new"
    id=$(python3 -I -c 'import json,sys
for l in open(sys.argv[1]):
    if l.strip():
        e=json.loads(l)
        if e.get("event")=="ready": print(e["id"])' "$W/new")
    [ -n "$id" ] || { cat "$W/new" >&2; exit 1; }
fi
echo "machine $id"
# A machine that was used before starts empty: its containers, volumes and files would all be in the snapshot.
on 300 'until docker info >/dev/null 2>&1; do sleep 1; done; docker ps -aq | xargs -r docker rm -f; docker volume ls -q | xargs -r docker volume rm; docker images --format "{{.Repository}}:{{.Tag}}" | grep -E "^(freemix-ci|fmimg):" | xargs -r docker rmi -f; sudo rm -rf fm fmroot; mkdir -p fm' >/dev/null
put "$W/context.tgz" /home/user/fm/context.tgz
put "$W/tree.tgz" /home/user/fm/tree.tgz
on 120 'until docker info >/dev/null 2>&1; do sleep 1; done'
on 0 "cd fm && rm -rf context tree && mkdir tree && tar xzf context.tgz && tar xzf tree.tgz -C tree && docker build --progress plain --build-arg IMAGE_ID=$number -t $image context" >"$out/build.log" 2>&1 || { tail -40 "$out/build.log"; echo "build.sh: the image did not build; machine $id is still there" >&2; exit 1; }
on 900 "docker run --rm --init --privileged --shm-size 2g -v /dev:/dev -v /lib/modules:/lib/modules:ro -v /home/user/fm/tree:/tree:ro $image /opt/fm/selftest.sh /tree" >"$out/selftest.log" 2>&1 || { cat "$out/selftest.log"; echo "build.sh: the self-test failed; machine $id is still there" >&2; exit 1; }
cat "$out/selftest.log"
for f in packages.lock wheels.lock; do
    on 60 "docker run --rm $image cat /opt/fm/$f" >"$out/$f"
    [ ! -f $here/$f ] || cmp -s $here/$f "$out/$f" || echo "CHANGED $f: compare it with the one in the tree"
done
# The image travels as a file. The provider keeps Docker images too, but its save can meet its own load and then deletes a large one (24 Dec 2026).
# What stays on the disk: that file, the name and up.sh. No container, no build cache, no uploads.
on 0 "cd fm && rm -f key image.tar && docker save $image -o image.tar && sha256sum image.tar >image.sum && docker rmi $image >/dev/null && cp context/up.sh up.sh && echo $image >image && rm -rf context context.tgz tree tree.tgz && docker builder prune -af >/dev/null && docker ps -aq | xargs -r docker rm -f; docker images; ls -la; for f in .config/gh/hosts.yml .git-credentials .codex/auth.json .claude/.credentials.json; do [ ! -e ~/\$f ] || echo LOGIN ~/\$f; done; ! boat --no-update list --json >/dev/null 2>&1 || echo LOGIN boat" >"$out/machine.log"
cat "$out/machine.log"
! grep -q '^LOGIN' "$out/machine.log" || { echo "build.sh: the machine holds a login; nothing saved" >&2; exit 1; }
# Uploads need an open machine (`boat files put` is refused under boat-only). The snapshot keeps the policy: closed.
boat network set "$id" --inbound boat-only --wait >"$W/net" 2>&1 || { cat "$W/net" >&2; exit 1; }
boat snapshot "$id" "$name" --exact
n=0; until [ "$(saved)" = ready ]; do n=$((n + 1)); [ "$n" -lt 120 ] || { echo "build.sh: snapshot $name is $(saved)" >&2; exit 1; }; sleep 5; done
boat usage "$id" --json; echo
boat delete "$id" --yes >/dev/null && echo "SAVED $name; machine $id deleted"
