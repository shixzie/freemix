#!/bin/sh
# The priority of the sound helper's thread (IN-005, AU-003): taken directly, given by RealtimeKit, raised, or
# neither. An ordinary user asks a scripted RealtimeKit on a private system bus, and then the real rtkit-daemon.
# What the helper says is compared with what the kernel says.
# Outside its work folder it changes a folder in /tmp, a rule of polkit in /etc and the user fm-rtkit, and puts it back at its end.
. tools/e2e/lib.sh
. tools/e2e/pipewire_lib.sh
need_binary freemix-desktop
need_binary freemix-cli
install_desktop dbus python3-dbus-next rtkit polkitd pipewire pipewire-bin wireplumber
need chrt setpriv useradd userdel pw-cli
chrt -f 20 true || lacks "the right to real-time priority, which root has on most machines: without it nothing can be proven"
OPEN=$(mktemp -d /tmp/fm-rtkit.XXXXXX); chmod 755 "$OPEN"; cp "$FM_BIN/freemix-desktop" "$OPEN/"; chmod 755 "$OPEN/freemix-desktop"
cp "$FM_BIN/freemix-cli" "$OPEN/"; cp -r locale "$OPEN/locale"; chmod -R a+rX "$OPEN"
# A bus turns away a user without an account.
RULES=/etc/polkit-1/rules.d
[ -d "$RULES" ] || MADE_RULES=1
leave() {
    code=$?
    trap - EXIT INT TERM
    for p in $PIDS; do kill -KILL "$p" 2>/dev/null || true; done
    rm -rf "$OPEN" "$RULES/00-fm-rtkit-test.rules"
    [ -z "${MADE_RULES:-}" ] || rmdir -p "$RULES" 2>/dev/null || true
    give_back
    exit "$code"
}
trap leave EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
borrow_user fm-rtkit --system --no-create-home --user-group
USERID=$(id -u fm-rtkit); GROUPID=$(id -g fm-rtkit)
export DBUS_SYSTEM_BUS_ADDRESS="unix:path=$OPEN/bus"
as_user() { setpriv --reuid $USERID --regid $GROUPID --clear-groups --inh-caps=-all --bounding-set=-all env HOME=/nonexistent "$@"; }
asks() { as_user timeout --foreground 10 "$OPEN/freemix-desktop" priority; }
bus_conf() { # RULES
    echo "<busconfig><type>system</type><listen>unix:path=$OPEN/bus</listen><auth>EXTERNAL</auth>$1<policy context=\"default\"><allow user=\"*\"/><allow send_destination=\"*\"/><allow receive_sender=\"*\"/><allow own=\"*\"/></policy></busconfig>" >"$OPEN/bus.conf"
}
bus_up() { rm -f "$OPEN/bus"; dbus-daemon --config-file="$OPEN/bus.conf" --nofork >"$FM_WORK/bus.log" 2>&1 & BUSPID=$!; PIDS="$PIDS $BUSPID"; until_ok 50 "system bus" test -S "$OPEN/bus"; }
bus_conf ""

[ "$("$OPEN/freemix-desktop" priority)" = "priority realtime" ] || fail "with the right to it the priority was not taken"
pass "who may take real-time priority takes it, without asking anybody"
[ "$(asks)" = "priority normal" ] || fail "no system bus: $(asks)"
bus_up
[ "$(asks)" = "priority normal" ] || fail "no RealtimeKit: $(asks)"
advice() { as_user FREEMIX_LOCALE_DIR="$OPEN/locale" "$OPEN/freemix-cli" --lang "$1" doctor 2>&1 | grep -A1 "$2" | tee "$FM_WORK/advice" || true; [ "$(wc -l <"$FM_WORK/advice")" = 2 ] && grep -q rtkit "$FM_WORK/advice" || fail "doctor does not warn in $1"; }
advice en 'WARNING  sound devices run at ordinary priority'; advice es 'dispositivos de sonido funcionan con prioridad normal'; advice ar 'أجهزة الصوت بأولوية عادية'
pass "doctor warns this user in English, Spanish and Arabic"
pass "without a system bus, or without RealtimeKit on it, an ordinary user's sound runs as before"

kit() { # MODE
    /usr/bin/python3 -B tools/e2e/rtkit_priority.py "$1" >"$FM_WORK/kit.$1" 2>"$FM_WORK/kit.err" & KIT=$!; PIDS="$PIDS $KIT"
    until_ok 50 "scripted RealtimeKit" grep -q ready "$FM_WORK/kit.$1"
}
unkit() { kill "$KIT"; wait "$KIT" 2>/dev/null || true; }
expect() { # MODE WORD
    kit "$1"; FROM=$(date +%s%N); GOT=$(asks); TOOK=$((($(date +%s%N) - FROM) / 1000000)); unkit
    echo "   $1: $GOT after $TOOK ms; $(tail -n +2 "$FM_WORK/kit.$1" | tr '\n' ' ')"
    [ "$GOT" = "priority $2" ] || fail "$1: expected $2"
}
expect grant realtime_kit
grep -q '"realtime", "priority": 15, "limit": \["150000", "150000"\]' "$FM_WORK/kit.grant" || fail "the limits of RealtimeKit were not kept"
expect high high; grep -q '"high", "priority": -9' "$FM_WORK/kit.high" || fail "the lowest nice level was not kept"
expect refuse normal
expect never normal; [ "$TOOK" -lt 1500 ] || fail "the sound waited $TOOK ms for RealtimeKit"
pass "RealtimeKit's yes, half yes, no and silence are each told as they are, within its limits and one second"

# A real capture by the ordinary user. The answer comes after the helper has gone on without it.
export NO_PULSE=1; start_session
pw-cli create-node adapter "{ factory.name=support.null-audio-sink node.name=fm_kit media.class=Audio/Sink object.linger=true audio.position=[ AUX0 AUX1 ] }" >/dev/null 2>&1
until_ok 50 "device" sh -c "'$DESK' nodes | grep -q fm_kit"
chmod 755 "$FM_WORK"/.. "$FM_WORK" "$XDG_RUNTIME_DIR" 2>/dev/null || true
ln -s "$XDG_RUNTIME_DIR" "$OPEN/run" 2>/dev/null || true
hears() { # NAME: captures for four seconds; the kernel's word on the thread is in POLICY
    # The user may not enter this folder, so the socket is opened up through a bridge.
    as_user env PIPEWIRE_REMOTE="$OPEN/pw" timeout --foreground 5 "$OPEN/freemix-desktop" capture fm_kit.monitor 2 3>"$OPEN/sound" 2>"$OPEN/said" & JOB=$!
    sleep 4; P=$(pgrep -n -f "^$OPEN/freemix-desktop capture" || true); POLICY=$([ -z "$P" ] || chrt -p "$P" | head -n 1); wait "$JOB" 2>/dev/null || true
    echo "   $1: $(grep priority "$OPEN/said" | tr '\n' ' '); kernel: $POLICY; $(wc -c <"$OPEN/sound") bytes"
    [ "$(wc -c <"$OPEN/sound")" -gt 384000 ] || { cat "$OPEN/said"; fail "no sound for the ordinary user"; }
}
/usr/bin/python3 -B - "$OPEN/pw" "$XDG_RUNTIME_DIR/pipewire-0" <<'P' &
import array, os, socket, sys, threading
# Passes messages and their descriptors both ways.
s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); os.chmod(sys.argv[1], 0o666); s.listen()
def carry(a, b):
    while True:
        try: data, fds, _, _ = socket.recv_fds(a, 65536, 28)
        except OSError: data, fds = b'', []
        if not data:
            for x in (a, b):
                try: x.shutdown(socket.SHUT_RDWR)
                except OSError: pass
            return
        n = socket.send_fds(b, [data], fds)
        if n < len(data): b.sendall(data[n:])
        for f in fds: os.close(f)
while True:
    a, _ = s.accept(); b = socket.socket(socket.AF_UNIX); b.connect(sys.argv[2])
    for x in ((a, b), (b, a)): threading.Thread(target=carry, args=x, daemon=True).start()
P
PIDS="$PIDS $!"; until_ok 50 "bridge" test -S "$OPEN/pw"; touch "$OPEN/sound" "$OPEN/said"; chown $USERID "$OPEN/sound" "$OPEN/said"
kit late; hears late; unkit
[ "$(tr '\n' ' ' <"$OPEN/said" | grep -c 'priority normal .*priority realtime_kit')" = 1 ] || { cat "$OPEN/said"; fail "the late yes was not told"; }
case $POLICY in *SCHED_RR*) ;; *) fail "the kernel says $POLICY" ;; esac
pass "a yes that comes late is told when it comes, and the sound has not waited for it"

# The real rtkit-daemon and the real polkit. No login session exists here, so a rule stands for "active at the desk".
kill "$BUSPID"; wait "$BUSPID" 2>/dev/null || true
RTKIT=$(ls /usr/libexec/rtkit-daemon /usr/lib/rtkit/rtkit-daemon 2>/dev/null | head -n 1); POLKIT=$(ls /usr/lib/polkit-1/polkitd /usr/libexec/polkitd 2>/dev/null | head -n 1)
[ -n "$RTKIT" ] && [ -n "$POLKIT" ] || fail "rtkit-daemon or polkitd is not installed"
mkdir -p /etc/polkit-1/rules.d
RULE=/etc/polkit-1/rules.d/00-fm-rtkit-test.rules
real() { # yes|no
    echo "polkit.addRule(function(action, subject) { if (action.id.indexOf('org.freedesktop.RealtimeKit1.') == 0) return polkit.Result.$1; });" >"$RULE"; chmod 644 "$RULE"
    bus_up; "$POLKIT" --no-debug >"$FM_WORK/polkit.log" 2>&1 & A=$!
    # It forbids itself to write files, and a log file would be its end: so the log goes through a pipe.
    rm -f "$FM_WORK/rtkit.pipe"; mkfifo "$FM_WORK/rtkit.pipe"; cat "$FM_WORK/rtkit.pipe" >"$FM_WORK/rtkit.log" &
    "$RTKIT" --stderr 2>"$FM_WORK/rtkit.pipe" & B=$!; PIDS="$PIDS $A $B"
    until_ok 50 "rtkit-daemon and polkitd" sh -c "dbus-send --bus=unix:path=$OPEN/bus --print-reply --dest=org.freedesktop.DBus / org.freedesktop.DBus.ListNames | tee $FM_WORK/names | grep -q RealtimeKit1 && grep -q PolicyKit1 $FM_WORK/names"
    GOT=$(asks); echo "   real rtkit-daemon, polkit $1: $GOT"
}
echo "VERSIONS $(dpkg-query -W -f '${Package} ${Version}, ' rtkit polkitd dbus)"
real YES
[ "$GOT" = "priority realtime_kit" ] || { tail -n 15 "$FM_WORK/rtkit.log" "$FM_WORK/polkit.log" "$FM_WORK/bus.log" >&2; fail "the real RealtimeKit gave nothing"; }
hears "real rtkit-daemon"; case $POLICY in *SCHED_RR*) ;; *) fail "the kernel says $POLICY" ;; esac
kill "$A" "$B" "$BUSPID"; wait "$A" "$B" "$BUSPID" 2>/dev/null || true
real NO; [ "$GOT" = "priority normal" ] || fail "refused by polkit, and still $GOT"
pass "the real rtkit-daemon gives an ordinary user's sound thread real-time priority, and its refusal is told"
echo "PASS rtkit_priority"
