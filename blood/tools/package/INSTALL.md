# FreeMix on Linux

## Debian package

    apt install ./freemix_*.deb          # brings FFmpeg and the time zones
    freemix-cli doctor                   # says what is missing
    systemctl enable --now freemix       # starts now and at every boot

The show, recordings and access tokens are in `/var/lib/freemix`, which only the
user `freemix` can read. Options are in `/etc/default/freemix`. As a program of your
own session, which screens and windows need, start `systemctl --user start freemix`
instead; its state is in `~/.local/state/freemix` and its options in
`~/.config/freemix/options`. Do not run both: they use the same ports.

Clients need a token: `sudo cat /var/lib/freemix/tokens`. For freemix-cli, set
`FREEMIX_CONTROL_TOKEN` to one of them.

An upgrade does not touch a running daemon. Restart it when no show is on. Removing
the package keeps `/var/lib/freemix`; `apt purge freemix` deletes it with every
recording in it.

## Archive

Unpack `freemix-*.tar.xz` anywhere. The service files in `lib/systemd` expect
`/opt/freemix`. Without a service: `lib/freemix/start STATE_DIR [options]`.

## Where things are found

Every program looks for FreeMix's other programs in its own folder, and for data in
`../share/freemix` from there. An option such as `--locale-dir` or
`--browser-helper` comes first. `FREEMIX_LOCALE_DIR`, with an absolute path, is
used only if the installation has no such data. The current folder and `PATH` are never
searched for them. FFmpeg and other programs of the system come from `PATH`.

## Control from Bitfocus Companion

Start freemixd with `--vmix-listen`, then use Companion's own vMix module. This
package holds no Companion module.
