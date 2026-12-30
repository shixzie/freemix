#!/bin/sh
# Builds the programs of a release for Linux, always with the same settings:
#   build.sh OUT [NAME ...]      the programs into OUT; without names, all of programs.tsv
# Run it from blood/. Needs blood, and the clang and lld it uses, and python3. OUT/build-tools.tsv says which.
# Stops at the first program that needs a newer glibc than pkgs/install/release.blood promises.
#
# What would otherwise come from this machine:
#   BLOOD_NO_RELR   by itself the compiler looks at this system's glibc and may pack
#                   relocations so that glibc older than 2.36 cannot load the program
#   the variables   of a shell can add flags, another compiler or another processor
#   LLVM            the compiler takes the newest LLVM that the system has, whatever `clang` means here, and
#                   no variable changes its linker. Another version makes other bytes. So the system may
#                   have only the one of `clang`, and each program is asked afterwards which linker made it.
#                   Compare build-tools.tsv before the programs.
set -eu
umask 022
out=${1:?usage: build.sh OUT [NAME ...]}
shift
[ -f tools/package/programs.tsv ] || { echo "build.sh: run it from blood/" >&2; exit 2; }
for tool in blood clang ld.lld python3; do command -v "$tool" >/dev/null || { echo "build.sh: needs $tool" >&2; exit 2; }; done
for name in $(env | sed -n 's/^\(BLOOD_[A-Z0-9_]*\)=.*/\1/p') CC CFLAGS CPPFLAGS LDFLAGS LD_LIBRARY_PATH LIBRARY_PATH CPATH C_INCLUDE_PATH; do
    # These say where and how fast to build, and change nothing in a program.
    case "$name" in BLOOD_JOBS | BLOOD_CACHE_DIR | BLOOD_CACHE_MAX_GB | BLOOD_PKG_CACHE | BLOOD_OBJ_CACHE) ;; *) unset "$name" ;; esac
done
export BLOOD_NO_RELR=1 BLOOD_CPU=x86-64-v3
llvm=$(clang -dumpversion | cut -d. -f1)
newer=""
for tool in $(ls /usr/bin /usr/local/bin 2>/dev/null | sed -n 's/^\(clang\|ld\.lld\)-\([0-9][0-9]*\)$/\2/p' | sort -nu); do
    [ "$tool" = "$llvm" ] || newer="$newer $tool"
done
[ -z "$newer" ] || { echo "build.sh: clang is version $llvm here, but this system also has LLVM$newer, and the compiler may use that. Build on a system with one version" >&2; exit 2; }
linker=$(ld.lld --version | sed -n '1s/.*LLD \([0-9][0-9.]*\).*/\1/p')
mkdir -p "$out"
out=$(cd "$out" && pwd)
db=${FM_DB:-$out/.db}
blood pkg fetch
all=$(awk -F'\t' '!/^#/ && $3 == "yes" {print $1}' tools/package/programs.tsv)
[ -n "$all" ] || { echo "build.sh: programs.tsv names no program" >&2; exit 2; }
for name in ${*:-$all}; do
    entry=$(awk -F'\t' -v n="$name" '$1 == n && $3 == "yes" {print $2}' tools/package/programs.tsv)
    [ -n "$entry" ] || { echo "build.sh: $name is no program of the Linux release" >&2; exit 2; }
    blood build --db "$db" "$entry" -o "$out/$name" </dev/null >"$out/.log" 2>&1 || { cat "$out/.log" >&2; echo "build.sh: $name failed" >&2; exit 1; }
    grep -aq "LLD $linker" "$out/$name" || { echo "build.sh: $name was not linked by LLD $linker, which is what ld.lld is here" >&2; exit 1; }
    python3 -B tools/package/package.py glibc "$out/$name" >"$out/.log" || exit 1
    echo "built $name"
done
rm -f "$out/.log"
{
    printf 'blood\t%s\n' "$(blood --version | head -1)"
    printf 'clang\t%s\n' "$(clang --version | head -1)"
    printf 'lld\t%s\n' "$(ld.lld --version | head -1)"
} >"$out/build-tools.tsv"
