# FreeMix on Linux

FreeMix needs an x86-64 processor with AVX2 (Intel Haswell, AMD Zen or newer) and a
system with glibc @GLIBC@ or newer and Linux @KERNEL@ or newer. FFmpeg must be 5.1 or
newer. `freemix-cli doctor` checks this, and what else is missing.

Tried: the packages on Debian 12 and 13, Ubuntu 24.04 and Fedora 43, and the archive on
Debian 12, Ubuntu 24.04 and Arch. On Ubuntu 22.04 and AlmaLinux 9 the programs start, but
the FFmpeg of Ubuntu 22.04 is too old. FreeMix does not run on Alpine or another system
with musl.

The virtual microphone needs this version or a newer one on PipeWire 1.0.5 (Ubuntu 24.04);
before, it was silent there. It was tried with PipeWire 1.4.2 (Debian 13) on x86-64 and
arm64, and on arm64 with 0.3.65 (Debian 12) and 1.0.5, both only with a small picture.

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
install the `.deb` file of Google Chrome from google.com/chrome. The snap can stay.

No package holds `freemix-fx-host`, the helper for visual effects, so far. Built from the
sources, it needs `libegl1` (Fedora: `mesa-libEGL`), and for FFGL plug-ins also `libglew2.2`
(Fedora: `libGLEW`), which the package only suggests. ISF shaders do without the second.
Debian forky and Ubuntu 26.10 have only `libglew2.3`, with which FFGL plug-ins do not work yet.

## Archive

Unpack `freemix-linux.tar.xz` anywhere. Without a service, start it with
`lib/freemix/start STATE_DIR [options]`. The service files in `lib/systemd` expect
`/opt/freemix`:

    tar -xf freemix-linux.tar.xz -C /opt
    useradd --system --user-group --home-dir /var/lib/freemix --no-create-home --shell /usr/sbin/nologin freemix
    systemctl enable --now /opt/freemix/lib/systemd/system/freemix.service

For an upgrade, move the old folder away, unpack the new one, delete the old one, run
`systemctl daemon-reload`, and restart the service when no show is on.

## For agents

This section is enough to install FreeMix, run a show and read the result without a
person. `freemix-cli agent` answers in JSON. An error has a stable `code`, a `message`,
and `retryable`: whether the same call may be sent again.

Install the package as above, or unpack the archive, which needs no root:

```sh
tar -xf freemix-linux.tar.xz -C "$HOME"
export PATH="$HOME/freemix/bin:$PATH"
freemix-cli agent call installation.check
```

In the answer, `next` is the one thing to do now. `ok` is false if a show cannot run;
warnings only name features that are missing. Repeat until `next` says to start a show.

Start one. This show records Program when it is told to. With `--sim` in place of
`--native-media` and without the recording, it needs no FFmpeg and opens no device.

```sh
STATE="$HOME/freemix-show"
"$HOME/freemix/lib/freemix/start" "$STATE" --native-media --listen 127.0.0.1:8870 \
    --control-listen 127.0.0.1:8871 --record-program "$STATE/program.mp4" \
    >"$HOME/freemix-show.log" 2>&1 &
```

An agent gets its own key, made from an access token. It has the rights of that token,
and the show records what is done with it as done by an agent. Wait until the show answers:

```sh
until [ -s "$STATE/tokens" ]; do sleep 0.2; done
. "$STATE/tokens"
FREEMIX_CONTROL_TOKEN=$(FREEMIX_CONTROL_TOKEN=$FREEMIX_OPERATOR_TOKEN freemix-cli agent key)
export FREEMIX_CONTROL_TOKEN
until freemix-cli agent call show.get --control 127.0.0.1:8871; do sleep 0.5; done
```

`project` in that answer is the ID of the show. An MCP client takes this entry, with
that ID for `PROJECT` and the key for `KEY`:

```json
{ "mcpServers": { "freemix": {
    "command": "freemix-cli",
    "args": ["mcp", "--control", "127.0.0.1:8871", "--project", "PROJECT", "--grant", "switch,record"],
    "env": { "FREEMIX_CONTROL_TOKEN": "KEY" } } } }
```

If the client does not use this `PATH`, write the full path of `freemix-cli`. Without a
client, the same server speaks JSON-RPC over standard input and output, a message a line:

    freemix-cli mcp --control 127.0.0.1:8871 --project PROJECT --grant switch,record

The server has two tools. `execute` runs a short program; its description has the rules
and lists what there is. `search` finds methods by name or by words such as `go live`,
each with its signature, and a program can call `search("go live")` too. This program
starts the recording and puts another input on Program:

```js
const show = await tools.show.get({});
const { items } = await tools.inputs.list({});
const other = items.find(i => i.id !== show.desiredProgram);
if (!other) throw new Error("the show has only one input");
const { project, log } = show;
const taping = await tools.recorders.set({ slot: 1, active: true, project, log, revision: show.revision, retryKey: "first-show-record" });
let last = taping;
if (show.desiredPreview !== other.id) {
    last = await tools.switcher.preview({ input: other.id, project, log, revision: taping.revision, retryKey: "first-show-preview" });
}
await tools.switcher.cut({ project, log, revision: last.revision, retryKey: "first-show-cut" });
return { onAir: other.name };
```

Each change names the `revision` that it is based on, and its answer has the next one.
A program can also wait, with `await sleep(ms)` or `await wait_for({...})`. Here a second
one, sent some seconds later, ends the recording:

```js
const show = await tools.show.get({});
await tools.recorders.set({ slot: 1, active: false, project: show.project, log: show.log, revision: show.revision, retryKey: "first-show-stop" });
return { program: show.program };
```

Run `return await tools.outputs.get({})` until `state` of the recorder is `off`. Then the file is whole:

```sh
ffprobe -v error -show_entries format=duration -of csv=p=0 "$STATE/program.mp4"
```

End the show with `kill` and the process of `freemixd`, or `systemctl stop freemix`.
It saves the show first.

Without `--grant` an agent only reads. Give it the grants of its work and no more. A grant does
not widen the token: a method also needs the token that the last column names. The admin
token can do everything in the table, the operator token also what needs the viewer token:

| Work | Grant | Token |
|---|---|---|
| read the show, inputs, outputs, statistics | none | viewer |
| read sound, overlay queues, cameras that move, slides, guests, script texts and logs | none | operator |
| read media lists, triggers, data sources, displays, the channels of a strip | none | admin |
| read title texts, scenes, grades, cue lists | `graphics-read` | admin; operator for `titles.takeable`, `sets.live` and `sets.cameras` |
| cut, fade, overlays, titles on and off air | `switch` | operator |
| change inputs, scenes, titles, playlists, routes, shortcuts, scripts, production clocks, fader groups | `edit` | admin |
| change microphone groups, sound processing, intercom channels, the output patch | `edit` | operator |
| play and position clips, turn slides, move cameras | `media` | operator; admin to draw on the picture |
| faders, mutes, buses, talkback | `audio` | operator |
| plugin settings | `plugins` | operator |
| start, stop and set production clocks | `clocks` | operator |
| run playlists, cues and shortcuts | `automation` | operator |
| start and stop recordings | `record` | operator; admin for `replay.configure` |
| start and stop streams | `stream` | operator |
| mark, play and sort replay events | `replay` | operator |
| build and change reels | `replay` | admin |
| undo and redo, also of what others did | `history` | admin |
| run one script, by its ID | `script:ID` | operator |
| answer and dial telephone calls | `calls` | operator |
| alerts, guests and reports for support | `station` | operator |
| list paired devices, revoke them | `pairing` | admin |

Never give an agent:

- a key made from the admin token, unless the table asks for it. The grants are checked by
  `freemix-cli` and not by the show, so whoever holds that key can do everything;
- an access token itself, the file `tokens`, or the state folder. Where a person's show
  runs, run the agent as another user of the system than freemixd, so that it cannot read them;
- a grant "in case it is needed", or `history` while people work on the show;
- a daemon started with `--vmix-listen`, if the agent shares its machine: that port asks
  nobody for a token, and grants do not hold there.

## Is this the released program?

`SHA256SUMS` has the digest of each file of a release, and `sha256sum -c SHA256SUMS`
compares them. `freemix-cli doctor --files` compares the installed files. The same
source gives the same bytes on every machine: `tools/e2e/rebuild_compare.sh` builds a
release again and compares. `freemix.spdx.json` lists what is in the programs, from
where and under which licence.

## Are the lists of the recordings whole?

A recording session keeps a list of its files beside them. It holds 1,024 recordings and
says itself when there were more; replay and cut lists do not know those, but the files
are whole. `freemix-cli doctor --recordings FOLDER` names such lists. A new list begins
once all recorders have been stopped.

## Where things are found

Every program looks for FreeMix's other programs in its own folder, and for data in
`../share/freemix` from there. An option such as `--locale-dir` or
`--browser-helper` comes first. `FREEMIX_LOCALE_DIR`, with an absolute path, is
used only if the installation has no such data. The current folder and `PATH` are never
searched for them. FFmpeg and other programs of the system come from `PATH`.

## Displays

Program or another picture can fill a display of an X11 desktop: add
`--display-output display=index:0,source=program` to the options. No package is needed
for it. freemixd must be told which desktop, by `DISPLAY` and `XAUTHORITY`, and be allowed
to read the file that `XAUTHORITY` names. The system service has neither. Start freemixd
from a terminal of that desktop, or use the service of your own session, after

    systemctl --user import-environment DISPLAY XAUTHORITY

Without them freemixd refuses to start and names the reason. With
`--display-presenter-if-available` it starts anyway, without the displays.

An output saved with an exact mode sets that mode on its display and puts the
old one back at the end of the show. An output with the current mode sets none.
If freemixd is killed or crashes, the display stays in the mode of the show.
Start freemixd again on the same desktop: before its first output opens it
gives the display its own mode back, which it had written down on the X server,
whatever the outputs of the new show are. The log says so:

    freemixd: display DP-1: given back 3840x2160 at 60 Hz; a show that ended without giving it back had left 1920x1080 at 50 Hz

If the new show wants an exact mode on that display, it is set instead, and the
display gets its own mode back when that show ends. A start without any option
for display outputs does not look at the displays.

FreeMix tries once. If the desktop refuses or undoes it, the row of the output
and the log say that the display is still in the mode that was left. The note
also ends with the X server. In both cases put the mode back in the settings of
the desktop, or with the name of the socket from `xrandr`:

    xrandr --output DP-1 --mode 3840x2160 --rate 60

The log of the show names the old mode in its first line about that display:

    freemixd: display DP-1: mode set to 1920x1080 at 50 Hz, was 3840x2160 at 60 Hz

## Web pages and memory

Web pages used as inputs may take half of the machine's memory together, or half of
the limit that FreeMix runs under. Each page gets an equal part, at most 2 GiB;
`--browser-memory MIB` sets another figure for each. The rest stays with the show.

As a service, the kernel enforces both limits: a page above its own ends, without
swapping, is reported as `page_memory` and starts again. This needs systemd and
cgroup v2, which every supported distribution has. The units ask for it with
`Delegate=memory`; a drop-in that sets `ProtectControlGroups=yes` takes it away.

Without that, as when freemixd is started by hand, in most containers or on macOS,
there is no hard limit. On Linux FreeMix then looks 40 times a second and stops a
page above its limit, but a page that grows quickly can get past it for a moment and
the system may swap. freemixd says so when it starts. By hand with the hard limit:

    systemd-run --user --scope -p Delegate=yes PREFIX/lib/freemix/start STATE_FOLDER

## Control from Bitfocus Companion

Start freemixd with `--vmix-listen`, then use Companion's own vMix module. This
package holds no Companion module.
