#!/bin/sh
# Runs the end-to-end scripts that MANIFEST.tsv lists, one after another, and prints one table.
#   tools/e2e/run_all.sh [--only NAME,NAME] [--area AREA,AREA] [--feature IN-011] [--list]
#   tools/e2e/run_all.sh --background --out DIR     goes on without this shell; --status DIR tells how far it is
# Needs FM_BIN, the directory of built executables. Run it from blood/. See run_all.py --help.
exec python3 -B -P "$(dirname "$0")/run_all.py" "$@"
