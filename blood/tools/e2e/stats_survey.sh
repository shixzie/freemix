#!/bin/sh
# What the sandbox's kernel exposes to the statistics readers. Reads only.
set -u
show() { echo "== $1"; if [ -r "$1" ]; then head -c 1500 "$1" | cut -c1-240; echo; else echo "(absent)"; fi; }
uname -a; nproc; df -B1 / /tmp "${FM_WORK:-/tmp}"; ls -d /sys/class/thermal/* /sys/block/* 2>&1 | head
for f in /proc/self/stat /proc/self/cgroup /sys/fs/cgroup/memory.current /sys/fs/cgroup/memory.max /sys/fs/cgroup/memory.events \
  /sys/fs/cgroup/cpu.max /proc/pressure/cpu /proc/pressure/memory /proc/pressure/io /proc/diskstats /proc/net/dev /proc/net/snmp \
  /proc/meminfo /proc/self/smaps_rollup /proc/self/status /proc/self/limits /proc/self/mountinfo /sys/devices/system/cpu/cpu0/cpufreq/scaling_cur_freq; do show "$f"; done
head -3 /proc/stat
