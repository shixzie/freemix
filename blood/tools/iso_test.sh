#!/usr/bin/env bash
# Usage: iso_test.sh <slug> <pkg-or-app-folder-name> [more-names...] [-- blood-test-extra-args]
# Copies named members (from pkgs/ or apps/) plus _deps, types, caps into a private workspace
# so other agents' in-progress files are never parsed or loaded.
set -euo pipefail
export PATH="$HOME/.blood/bin:$PATH"
SRC="$(cd "$(dirname "$0")/.." && pwd)"
SLUG="${1:?usage: iso_test.sh <slug> <member>... [-- extra blood test args]}"
shift
PKGS=(pkgs/_deps pkgs/types pkgs/caps)
EXTRA=()
while [ $# -gt 0 ]; do
  if [ "$1" = "--" ]; then
    shift
    EXTRA=("$@")
    break
  fi
  if [ -d "$SRC/pkgs/$1" ]; then rel="pkgs/$1"
  elif [ -d "$SRC/apps/$1" ]; then rel="apps/$1"
  else echo "iso_test.sh: unknown member $1" >&2; exit 2
  fi
  found=0
  for existing in ${PKGS[@]+"${PKGS[@]}"}; do
    if [ "$existing" = "$rel" ]; then found=1; fi
  done
  if [ "$found" = "0" ]; then PKGS+=("$rel"); fi
  shift
done
BASE="${TMPDIR:-/tmp}/blood-iso-$SLUG"
mkdir -p "$BASE/pkgs" "$BASE/apps"
for rel in "${PKGS[@]}"; do
  dest="$BASE/$rel"
  mkdir -p "$dest"
  rsync -a --delete --exclude '.blood' "$SRC/$rel/" "$dest/"
done
# `tls` has its rights either from its own Dep line or from a grant; the compiler refuses both at once.
tls='        Grant { via: ["http", "tls"], caps: [.Fs] }'
if grep -qs 'name: "tls"' "$BASE"/*/*/package.blood; then tls=""; fi
cat > "$BASE/workspace.blood" <<WSEOF
Workspace {
$(grep 'toolchain:' "$SRC/workspace.blood")
    members: ["pkgs/*", "apps/*"]
    grants: [
        Grant { via: ["http", "schedule"], caps: [.Clock] }
$tls
        Grant { via: ["http", "tls.io"], caps: [.Fs, .Net] }
    ]
}
WSEOF
cd "$BASE"
blood pkg lock >/dev/null
TARGETS=()
for rel in "${PKGS[@]}"; do
  case "$rel" in pkgs/_deps|pkgs/types|pkgs/caps) ;; *) TARGETS+=("$rel");; esac
done
if [ ${#TARGETS[@]} -eq 0 ]; then TARGETS=(pkgs/types); fi
exec blood test --db "$BASE/store-db" "${TARGETS[@]}" ${EXTRA[@]+"${EXTRA[@]}"}
