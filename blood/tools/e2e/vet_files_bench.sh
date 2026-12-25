#!/bin/sh
# What checking a project in a child first adds to opening it with the CLI, for 4 and for 256 inputs, the most a show takes. Linux only.
. tools/e2e/lib.sh
need python3
need_binary freemix-cli
python3 -B -u tools/e2e/vet_files.py bench || fail "vet_files_bench: see above"
pass "vet_files_bench"
