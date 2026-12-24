#!/bin/sh
# Builds the programs of a release for Linux, always with the same settings:
#   build.sh OUT [NAME ...]      the programs into OUT; without names, all of programs.tsv
# Run it from blood/. Needs blood, and the clang and lld it uses. OUT/build-tools.tsv says which.
#
# What would otherwise come from this machine:
#   BLOOD_NO_RELR   by itself the compiler looks at this system's glibc and may pack
#                   relocations so that glibc older than 2.36 cannot load the program
#   the variables   of a shell can add flags, another compiler or another processor
set -eu
umask 022
out=${1:?usage: build.sh OUT [NAME ...]}
shift
[ -f tools/package/programs.tsv ] || { echo "build.sh: run it from blood/" >&2; exit 2; }
for tool in blood clang ld.lld; do command -v "$tool" >/dev/null || { echo "build.sh: needs $tool" >&2; exit 2; }; done
for name in $(env | sed -n 's/^\(BLOOD_[A-Z0-9_]*\)=.*/\1/p') CC CFLAGS CPPFLAGS LDFLAGS LD_LIBRARY_PATH LIBRARY_PATH CPATH C_INCLUDE_PATH; do
    # These say where and how fast to build, and change nothing in a program.
    case "$name" in BLOOD_JOBS | BLOOD_CACHE_MAX_GB | BLOOD_PKG_CACHE | BLOOD_OBJ_CACHE) ;; *) unset "$name" ;; esac
done
export BLOOD_NO_RELR=1 BLOOD_CPU=x86-64-v3
mkdir -p "$out"
out=$(cd "$out" && pwd)
db=${FM_DB:-$out/.db}
[ -d .blood/pkgs ] || blood pkg fetch
all=$(awk -F'\t' '!/^#/ && $3 == "yes" {print $1}' tools/package/programs.tsv)
[ -n "$all" ] || { echo "build.sh: programs.tsv names no program" >&2; exit 2; }
for name in ${*:-$all}; do
    entry=$(awk -F'\t' -v n="$name" '$1 == n && $3 == "yes" {print $2}' tools/package/programs.tsv)
    [ -n "$entry" ] || { echo "build.sh: $name is no program of the Linux release" >&2; exit 2; }
    blood build --db "$db" "$entry" -o "$out/$name" </dev/null >"$out/.log" 2>&1 || { cat "$out/.log" >&2; echo "build.sh: $name failed" >&2; exit 1; }
    echo "built $name"
done
rm -f "$out/.log"
{
    printf 'blood\t%s\n' "$(blood --version | head -1)"
    printf 'clang\t%s\n' "$(clang --version | head -1)"
    printf 'lld\t%s\n' "$(ld.lld --version | head -1)"
} >"$out/build-tools.tsv"
