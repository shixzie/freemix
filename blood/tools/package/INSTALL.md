# FreeMix on Linux

FreeMix needs an x86-64 processor with AVX2 (Intel Haswell, AMD Zen or newer) and a
system with glibc @GLIBC@ or newer and Linux @KERNEL@ or newer. FFmpeg must be 5.1 or
newer. `freemix-cli doctor` checks this, and what else is missing.

Tried: the packages on Debian 12 and 13, Ubuntu 24.04 and Fedora 43, and the archive on
Debian 12, Ubuntu 24.04 and Arch. On Ubuntu 22.04 and AlmaLinux 9 the programs start, but
the FFmpeg of Ubuntu 22.04 is too old. FreeMix does not run on Alpine or another system
with musl.

## Package

    apt install ./freemix.deb            # Debian, Ubuntu; brings FFmpeg and the time zones
    dnf install ./freemix.rpm            # Fedora; see below for FFmpeg
    freemix-cli doctor                   # says what is missing
    systemctl enable --now freemix       # starts now and at every boot

The show, recordings and access tokens are in `/var/lib/freemix`, which only the
user `freemix` can read. Options are in `/etc/default/freemix`. As a program of your
own session, which screens and windows need, start `systemctl --user start freemix`
instead; its state is in `~/.local/state/freemix` and its options in
`~/.config/freemix/options`. Do not run both: they use the same ports.

Clients need a token: `sudo cat /var/lib/freemix/tokens`. For freemix-cli, set
`FREEMIX_CONTROL_TOKEN` to one of them.

An upgrade does not touch a running daemon: the show goes on with the old programs
until you restart it, when no show is on, with `systemctl restart freemix`. Until then
`freemix-cli doctor` reminds of it. Removing the package keeps `/var/lib/freemix`;
`apt purge freemix` deletes it with every recording in it. `dnf` never deletes it:
do that yourself.

Fedora's own `ffmpeg-free` lacks H.264 encoding with x264, which every recording and
stream needs. Install `ffmpeg` from RPM Fusion (`dnf swap ffmpeg-free ffmpeg
--allowerasing`). Ubuntu's Chromium is a snap, which FreeMix cannot use for web pages;
install Google Chrome or another Chromium package.

## Archive

Unpack `freemix-linux.tar.xz` anywhere. Without a service, start it with
`lib/freemix/start STATE_DIR [options]`. The service files in `lib/systemd` expect
`/opt/freemix`:

    tar -xf freemix-linux.tar.xz -C /opt
    useradd --system --user-group --home-dir /var/lib/freemix --no-create-home --shell /usr/sbin/nologin freemix
    systemctl enable --now /opt/freemix/lib/systemd/system/freemix.service

For an upgrade, move the old folder away, unpack the new one, delete the old one, run
`systemctl daemon-reload`, and restart the service when no show is on.

## Is this the released program?

`SHA256SUMS` has the digest of each file of a release, and `sha256sum -c SHA256SUMS`
compares them. `freemix-cli doctor --files` compares the installed files. The same
source gives the same bytes on every machine: `tools/e2e/rebuild_compare.sh` builds a
release again and compares. `freemix.spdx.json` lists what is in the programs, from
where and under which licence.

## Where things are found

Every program looks for FreeMix's other programs in its own folder, and for data in
`../share/freemix` from there. An option such as `--locale-dir` or
`--browser-helper` comes first. `FREEMIX_LOCALE_DIR`, with an absolute path, is
used only if the installation has no such data. The current folder and `PATH` are never
searched for them. FFmpeg and other programs of the system come from `PATH`.

## Control from Bitfocus Companion

Start freemixd with `--vmix-listen`, then use Companion's own vMix module. This
package holds no Companion module.
