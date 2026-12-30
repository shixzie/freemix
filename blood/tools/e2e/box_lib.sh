# A system of its own, booted with its systemd by systemd-nspawn. Shared by install_smoke.sh and
# systems_smoke.sh, which source it after lib.sh. Needs root. It has no network but its own loopback.
# ROOT is the folder of the system and TOKENS the file with the daemon's tokens.
BOX=""
BOX_OPTIONS=""
LEADER=""
MOUNTED="${BASE:-}/proc"

end_box() {
    [ -n "$BOX" ] || return 0
    [ -z "$LEADER" ] || kill -s RTMIN+4 "$LEADER" 2>/dev/null || true
    n=0
    while kill -0 "$BOX" 2>/dev/null && [ "$n" -lt 100 ]; do sleep 0.2; n=$((n + 1)); done
    kill -KILL "$BOX" 2>/dev/null || true
    wait "$BOX" 2>/dev/null || true
    BOX=""
    LEADER=""
}
leave() {
    code=$?
    trap - EXIT INT TERM
    end_box
    for place in $MOUNTED; do umount "$place" 2>/dev/null || true; done
    exit "$code"
}
trap leave EXIT

# boot_box FOLDER. BOX_OPTIONS: more options for systemd-nspawn, without spaces inside one.
boot_box() {
    SYSTEMD_NSPAWN_UNIFIED_HIERARCHY=1 systemd-nspawn -q --register=no --keep-unit --private-network $BOX_OPTIONS -D "$1" --boot >"$FM_WORK/boot" 2>&1 &
    BOX=$!
    n=0
    while :; do
        LEADER=$(pgrep -P "$BOX" -x systemd | head -1 || true)
        if [ -n "$LEADER" ]; then
            case "$(box systemctl is-system-running 2>/dev/null || true)" in running | degraded) break ;; esac
        fi
        n=$((n + 1))
        [ "$n" -lt 150 ] || { tail "$FM_WORK/boot"; fail "the system does not boot"; }
        sleep 0.4
    done
}

box() { nsenter -t "$LEADER" -m -u -i -n -p -C /usr/bin/env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin HOME=/root LC_ALL=C.UTF-8 "$@"; }
token() { sed -n "s/^FREEMIX_$1_TOKEN=//p" "$TOKENS"; }
# The status of /api/status with a token, or with that of a role. The token goes through stdin.
http() {
    case "$1" in viewer) key=$(token VIEWER) ;; *) key=$1 ;; esac
    printf 'header = "Authorization: Bearer %s"\n' "$key" | box curl -s -K - -o /dev/null -w '%{http_code}' http://127.0.0.1:8870/api/status || true
}
wait_ready() {
    n=0
    while [ ! -s "$TOKENS" ] || [ "$(http viewer)" != 200 ]; do
        n=$((n + 1))
        [ "$n" -lt 150 ] || { box journalctl --no-pager | tail -20; fail "the installed daemon does not answer"; }
        sleep 0.2
    done
}
cli() { box env FREEMIX_CONTROL_TOKEN="$(token ADMIN)" freemix-cli remote 127.0.0.1:8871 "$@"; }
# The show as the daemon has it: the playlist that this script saved, and what is on Program.
project() { cli playlist list --json | python3 -c 'import json,sys; d=json.load(sys.stdin); print(d["program"], json.dumps(d["playlist"]["entries"]))'; }
