#!/bin/sh
# Who the events and the journal name when no person acts: a control surface on a raw MIDI pseudo-terminal, a
# timed start, a cue that goes on by itself, a trigger rule and a data feed. Three runs, each on a new project.
# vMix, OSC and scripts are in wasm_daemon.sh. Needs freemixd and freemix-cli built in this slot, and the right
# to make a mount namespace: the daemon looks for MIDI devices in /proc/asound and /dev/snd only.
. tools/e2e/lib.sh
need python3 unshare mount
need_binary freemixd
need_binary freemix-cli
FM_MODULES="$PWD/tools/e2e/wasm"
export FM_MODULES
for round in 1 2 3; do
    export FM_ROUND="$FM_WORK/$round"
    mkdir -p "$FM_ROUND/snd" "$FM_ROUND/asound" "$FM_ROUND/realproc"
    # shellcheck disable=SC2016
    FM_WORK="$FM_ROUND" timeout --foreground 200 unshare -m sh -c '
        set -e
        mount --make-rprivate /
        mount --rbind /proc "$FM_ROUND/realproc"
        mount -t tmpfs none /proc
        for e in "$FM_ROUND"/realproc/[a-z]*; do n=${e##*/}; [ "$n" = asound ] || ln -s "$e" "/proc/$n"; done
        ln -s "$FM_ROUND/asound" /proc/asound
        mkdir -p /dev/snd
        mount --bind "$FM_ROUND/snd" /dev/snd
        exec python3 -B tools/e2e/actors_daemon.py
    ' || fail "actors_daemon, run $round: see above"
    pass "actors_daemon run $round of 3"
done
