#!/bin/sh
# Builds grade-probe optimised, from the packages it needs alone, and times the
# grade chain at 1920x1080.
set -eu
tree="$FM_WORK/tree"
mkdir -p "$tree/apps" "$tree/pkgs"
cp -a package.lock workspace.blood .blood "$tree/"
cp -a pkgs/_deps pkgs/types pkgs/color "$tree/pkgs/"
cp -a apps/freemix-grade-probe "$tree/apps/"
(cd "$tree" && blood build --release --db "$FM_WORK/db" freemix_grade_probe.main -o "$FM_WORK/grade-probe") >"$FM_WORK/build.log" 2>&1 \
    || { tail -30 "$FM_WORK/build.log"; exit 1; }
echo "$(nproc) CPUs, $(sed -n 's/^model name.*: //p' /proc/cpuinfo | head -1)"
"$FM_WORK/grade-probe"
