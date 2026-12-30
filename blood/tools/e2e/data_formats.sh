#!/bin/sh
# RSS, Atom, an HTML table, TSV and plain text as watched files in front of the real freemixd: each fills a title that is on
# Program, follows a change, keeps its last good row while the file is damaged, and goes on once it is whole again. The
# recording of Program is judged against titles that were typed by hand. No root, no network, no database.
#   FORMATS_RUNS=1           whole runs in a row
#   FORMATS_BREAK=twin       types one wrong word by hand: the run must then fail
# Needs freemixd and freemix-cli in $FM_BIN, ffmpeg with libx264, and python3.
. tools/e2e/lib.sh
need ffmpeg python3
need_binary freemixd
need_binary freemix-cli
runs="${FORMATS_RUNS:-1}"
n=1
while [ "$n" -le "$runs" ]; do
    mkdir -p "$FM_WORK/run-$n"
    FM_WORK="$FM_WORK/run-$n" timeout --foreground 400 python3 -B -u tools/e2e/data_formats.py || fail "data formats run $n"
    pass "data formats run $n of $runs"
    n=$((n + 1))
done
pass "data_formats"
