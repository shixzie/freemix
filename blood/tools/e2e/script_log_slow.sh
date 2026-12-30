#!/bin/sh
# Two failing scripts, one in text and one a module, on a disk that takes 0.4 s for each sync (RC-010): their log says
# that they failed and why, never that somebody stopped them. The log is read all the time until well after the end.
# Needs freemixd and freemix-cli built in this slot, and a C compiler.
. tools/e2e/lib.sh
need python3 cc
need_binary freemixd
need_binary freemix-cli
programs="$(cd "$FM_BIN" && pwd)"
slow="$FM_WORK/slow"
mkdir -p "$slow/bin" "$slow/work"
cc -O2 -shared -fPIC -o "$slow/slow_disk.so" tools/e2e/slow_disk.c -ldl || fail "cannot build the disk shim"
head -c 16 /dev/zero > "$slow/gate"
ln -sf "$programs/freemix-cli" "$slow/bin/freemix-cli"
cat > "$slow/bin/freemixd" <<EOF
#!/bin/sh
SLOW_ROOT="$slow/work" SLOW_SEE="$slow/work" SLOW_GATE="$slow/gate" SLOW_LOG="$slow/calls" SLOW_EVEN=400000 \\
    LD_PRELOAD="$slow/slow_disk.so" exec "$programs/freemixd" "\$@"
EOF
chmod +x "$slow/bin/freemixd"
FM_WORK="$slow/work" FM_BIN="$slow/bin" FM_MODULES="$PWD/tools/e2e/wasm" timeout --foreground 120 python3 -B tools/e2e/script_log_slow.py ||
    fail "script_log_slow: see above"
pass "script_log_slow"
