# Sourced by mem_*.sh: capped builds that report time, peak memory and output size.
export PATH="/root/.blood/bin:$PATH"
DBS="$FM_WORK/memdb"; mkdir -p "$DBS"

# capped TAG SECONDS MIN_AVAILABLE_MIB COMMAND...
# Runs COMMAND, kills it when it takes too long or free memory gets low. The peak counts what the
# machine moved to swap (swap_mib is the most of that), or a crowded machine would flatter the build.
capped() {
    tag=$1; limit=$2; floor=$3; shift 3
    out="$FM_WORK/$tag.log"
    begin=$(date +%s)
    setsid "$@" >"$out" 2>&1 &
    pid=$!
    peak=0; swapped=0; why=exit; trail=""; last=0
    while kill -0 "$pid" 2>/dev/null; do
        rss=$(ps -o rss= -g "$pid" 2>/dev/null | awk '{s+=$1} END {print int(s/1024)}')
        out_mib=$(for p in $(ps -o pid= -g "$pid" 2>/dev/null); do cat "/proc/$p/status" 2>/dev/null; done | awk '/^VmSwap/ {s+=$2} END {print int(s/1024)}')
        [ "$out_mib" -gt "$swapped" ] && swapped=$out_mib
        rss=$((${rss:-0} + out_mib))
        [ "${rss:-0}" -gt "$peak" ] && peak=$rss
        avail=$(awk '/MemAvailable/ {print int($2/1024)}' /proc/meminfo)
        spent=$(( $(date +%s) - begin ))
        if [ $((spent - last)) -ge 15 ]; then trail="$trail ${spent}s:${rss}M"; last=$spent; fi
        if [ "$avail" -lt "$floor" ]; then why=memory-cap; kill -9 -"$pid" 2>/dev/null; break; fi
        if [ "$spent" -ge "$limit" ]; then why=time-cap; kill -9 -"$pid" 2>/dev/null; break; fi
        sleep 0.5
    done
    code=0; wait "$pid" || code=$?
    spent=$(( $(date +%s) - begin ))
    echo "RESULT $tag: $why code=$code seconds=$spent peak_rss_mib=$peak swap_mib=$swapped trail=$trail"
}

symbols() {
    size "$1" | tail -1
    echo "text symbols: $(nm "$1" | grep -ciE ' t ')"
    ls -l "$1" | awk '{print "file bytes:", $5}'
}
