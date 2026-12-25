#!/bin/sh
# Files that someone else made, opened by the CLI and by Studio: a child of the same program reads each one first. A fault
# of the reader is then a refusal in words with nothing changed, never the end of the program; a file that took too long is
# refused as well; and the child says how much it read, which must be all of it. Studio has no windows on Linux: there its
# own code runs in freemix-rejoin-probe. Linux only.
. tools/e2e/lib.sh
need python3
need_binary freemix-cli
need_binary freemix-rejoin-probe
python3 -B -u tools/e2e/vet_files.py || fail "vet_files: see above"
pass "vet_files"
