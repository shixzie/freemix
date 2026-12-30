# Sourced by the PipeWire scripts after lib.sh: a private headless desktop session with a bus,
# PipeWire, WirePlumber and the PulseAudio server of PipeWire. Nothing leaves $FM_WORK.
HERE="$PWD/tools/e2e"
DESK="$FM_BIN/freemix-desktop"
PIDS=""
stop_all() {
    code=$?; trap - EXIT INT TERM
    # A command that failed under `set -e` prints no verdict of its own. 75 is no verdict, 77 a missing need.
    case "$code" in 0|75|77) ;; *) [ -n "${FAILED:-}" ] || echo "FAIL $(basename "$0") ended with exit $code outside its checks" >&2 ;; esac
    exec 8>&- 9>&- 2>/dev/null || true
    for p in $PIDS; do kill "$p" 2>/dev/null || true; done
    sleep 0.3
    for p in $PIDS; do kill -KILL "$p" 2>/dev/null || true; done
    end_own "$FM_WORK" freemixd ffmpeg
    give_back
    exit "$code"
}
trap stop_all EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

install_desktop() { # PACKAGES...: must be here; prints their versions. It installs nothing any more.
    want_packages "$@"
    echo "VERSIONS$(for p in "$@"; do printf ' %s %s,' "$p" "$(dpkg-query -W -f='${Version}' "$p")"; done) $(ffmpeg -version | head -1 | cut -d' ' -f1-3)"
}

until_ok() { # TENTHS WHAT COMMAND...
    left=$1; what=$2; shift 2
    until "$@" >/dev/null 2>&1; do
        left=$((left - 1))
        [ "$left" -gt 0 ] || { tail -n 5 "$FM_WORK"/*.err "$FM_WORK/pipewire.log" "$FM_WORK/wireplumber.log" >&2 2>/dev/null || true; fail "no $what"; }
        sleep 0.1
    done
}

# keep_sound FILE: the raw sound of a failed step, for a later look. It goes to $FM_KEEP if that is given, for the next job empties $FM_WORK; one file for each name.
keep_sound() {
    [ -n "${FM_KEEP:-}" ] || { echo "  for a later look: $1"; return 0; }
    kept="$FM_KEEP/$(basename "$0" .sh).$(basename "$1")"
    mkdir -p "$(dirname "$kept")" && cp "$1" "$kept" && echo "  kept for a later look: $kept"
}

start_pipewire() {
    rm -f "$XDG_RUNTIME_DIR"/pipewire-0*
    pipewire >"$FM_WORK/pipewire.log" 2>&1 & PW=$!; PIDS="$PIDS $PW"
    until_ok 100 "PipeWire socket" test -S "$XDG_RUNTIME_DIR/pipewire-0"
    wireplumber >"$FM_WORK/wireplumber.log" 2>&1 & WP=$!; PIDS="$PIDS $WP"
    # The session manager keeps the default output in this object. Before it exists, `pactl set-default-sink` is "Not supported".
    # Ten seconds by the clock: one pw-cli can take half a second.
    end=$(($(date +%s) + 10))
    until timeout --foreground 5 pw-cli ls Metadata 2>/dev/null | grep -q 'metadata.name = "default"'; do
        [ "$(date +%s)" -lt "$end" ] || until_ok 1 "session manager that keeps a default output" false
        sleep 0.1
    done
    # NO_PULSE=1: PipeWire without its PulseAudio server.
    [ -z "${NO_PULSE:-}" ] || { until_ok 100 "session manager" sh -c "pw-cli ls Client | grep -q WirePlumber"; return 0; }
    pipewire-pulse >"$FM_WORK/pulse.log" 2>&1 & PP=$!; PIDS="$PIDS $PP"
    until_ok 100 "PulseAudio server" pactl info
    # Until WirePlumber keeps the defaults, the server answers "Not supported" to a new default device.
    until_ok 100 "session manager" sh -c "pw-metadata -n default | grep -q 'Found \"default\" metadata'"
}

start_session() {
    export XDG_RUNTIME_DIR="$FM_WORK/run" HOME="$FM_WORK/home" XDG_STATE_HOME="$FM_WORK/state" XDG_CONFIG_HOME="$FM_WORK/config"
    mkdir -p "$XDG_RUNTIME_DIR" "$HOME" "$XDG_STATE_HOME" "$XDG_CONFIG_HOME"
    chmod 700 "$XDG_RUNTIME_DIR"
    unset DISPLAY WAYLAND_DISPLAY PIPEWIRE_REMOTE PULSE_SERVER 2>/dev/null || true
    BUS=--session
    if [ -n "${NO_SERVICES:-}" ]; then # a bus that starts nothing by itself, whatever is installed here
        echo '<busconfig><type>session</type><listen>unix:tmpdir=/tmp</listen><auth>EXTERNAL</auth><policy context="default"><allow send_destination="*" eavesdrop="true"/><allow eavesdrop="true"/><allow own="*"/></policy></busconfig>' >"$FM_WORK/bus.conf"
        BUS="--config-file=$FM_WORK/bus.conf"
    fi
    dbus-daemon "$BUS" --nofork --address="unix:path=$XDG_RUNTIME_DIR/bus" >"$FM_WORK/dbus.log" 2>&1 & PIDS="$PIDS $!"
    export DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus"
    until_ok 50 "session bus" test -S "$XDG_RUNTIME_DIR/bus"
    start_pipewire
}

run_for() { # SECONDS NAME ARGS...: raw output in NAME.raw, words in NAME.err
    secs=$1; name=$2; shift 2
    CODE=0; timeout --foreground "$secs" "$DESK" "$@" >"$FM_WORK/$name.raw" 2>"$FM_WORK/$name.err" || CODE=$?
}

# Red, green, blue and grey quarters, with one white pixel at 40,30.
quad() { # FILE
/usr/bin/python3 - "$1" <<'P'
import sys
o = bytearray()
for y in range(240):
    for x in range(320):
        r, g, b = ((200, 10, 20), (10, 200, 20), (10, 20, 200), (90, 100, 110))[(y >= 120) * 2 + (x >= 160)]
        if (x, y) == (40, 30): r = g = b = 255
        o += bytes((b, g, r, 0))
open(sys.argv[1], 'wb').write(o)
P
}
# GStreamer's sink ends itself when a consumer leaves ("PipeWire link to remote node was destroyed"),
# also after GStreamer's own source, so every case gets a new one.
P=""
produce() { # NAME
    if [ -n "$P" ]; then
        kill -KILL "$P" 2>/dev/null || true
        until_ok 50 "end of the old producer" sh -c "! '$DESK' nodes | grep -q '\"$1\"'"
    fi
    gst-launch-1.0 -q multifilesrc location="$FM_WORK/quad.raw" loop=true caps="video/x-raw,format=BGRx,width=320,height=240,framerate=25/1" \
        ! identity sleep-time=40000 ! pipewiresink mode=provide stream-properties="p,media.type=Video,media.class=Video/Source,node.name=$1,node.description=Quad" \
        >"$FM_WORK/$1.log" 2>&1 & P=$!; PIDS="$PIDS $P"
    until_ok 100 "producer $1" sh -c "'$DESK' nodes | grep -q '\"$1\"'"
}

judge() { # WHAT PYTHON
    /usr/bin/python3 -c "
import sys
sys.path.insert(0, '$HERE')
from pipewire_judge import *
W = '$FM_WORK'
$2
" || fail "$1"; pass "$1"; }
