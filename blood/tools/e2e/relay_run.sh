# Shared by the relay scripts, after lib.sh. Sets NODE, PROBE, STUDIO, KEYS, OUT, NLOG.
STUDIO="$FM_WORK/studio"
KEYS="$FM_WORK/node"
OUT="$FM_WORK/probe.out"
NLOG="$FM_WORK/node.log"
LOG="$NLOG"
PIDS=""
stop_all() {
    for p in $PIDS; do kill "$p" 2>/dev/null || true; done
    for p in $PIDS; do wait "$p" 2>/dev/null || true; done
    PIDS=""
}
finish() { code=$?; trap - EXIT INT TERM; stop_all; [ "$code" -eq 0 ] || [ ! -e "$OUT" ] || { tail -n 25 "$OUT"; grep -v sharing "$NLOG" | head -n 20; } >&2 || true; exit "$code"; }
trap finish EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Optimised builds, because these scripts measure time.
build_release() {
    NODE="$FM_WORK/freemix-capture-node"; PROBE="$FM_WORK/freemix-relay-probe"
    blood build --release --db "$FM_WORK/db" freemix_capture_node.main -o "$NODE" >"$FM_WORK/build.log" 2>&1 &&
        blood build --release --db "$FM_WORK/db" freemix_relay_probe.main -o "$PROBE" >>"$FM_WORK/build.log" 2>&1 ||
        { tail -n 30 "$FM_WORK/build.log" >&2; fail "the node and the probe build"; }
}

# until_line SECONDS FILE PATTERN: waits for a line.
until_line() {
    tries=$(($1 * 20))
    until grep -q -- "$3" "$2" 2>/dev/null; do
        tries=$((tries - 1)); [ "$tries" -gt 0 ] || return 1
        sleep 0.05
    done
}
