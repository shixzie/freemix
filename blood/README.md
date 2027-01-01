# FreeMix — Pure Blood Workspace

FreeMix is a live production system targeting the
vMix 29 Pro/Max feature surface, frozen at protocol **2.203** and project/preset schema
**119** (exact current versions, no legacy migrations). Everything here is Blood `0.0.28`
(Anomaly, pre-alpha).

For the architecture, the end-to-end flows and what is and is not covered, see [`../docs/blood-architecture.md`](../docs/blood-architecture.md).

What only people and real devices can prove is in [CERTIFICATION.md](CERTIFICATION.md); an outside security review starts from [SECURITY_REVIEW.md](SECURITY_REVIEW.md).

## Prerequisites

- Blood toolchain on `PATH`:
  ```sh
  export PATH="$HOME/.blood/bin:$PATH"
  blood --version   # 0.0.28, store vintage #b6a0044a
  ```
- Clang 16+ (platform linker/toolchain requirement).
- `wasm-ld` only for the Wasm build: `/usr/bin/wasm-ld` on Linux, or set `BLOOD_WASM_LD`
  to an LLVM `wasm-ld` driver (on macOS a linker-only shim was used).
- The packages that `package.lock` names, once for each machine and cache folder:
  ```sh
  blood pkg fetch            # needs GitHub; downloads what package.lock names
  git diff --exit-code package.lock
  ```
  Without them a build or test can end with "cannot read safe package tree ... run
  blood pkg fetch". The second command must print nothing. If it does, put the lock file back and ask.
- `bash`, `rsync` for the isolated test runner.

Run all commands below from this `blood/` directory.

## Workspace layout

```text
blood/
  workspace.blood     Workspace { members: ["pkgs/*", "apps/*", "vendor/psychoscript"] },
                      the compiler version and the http grants
  package.lock        the external Blood packages with their checksums
  pkgs/               library packages (freemix.*)
    _deps/            anchor package: keeps package.lock and http grants valid
  apps/               programs; tools/package/programs.tsv lists those of a release, freemix-*-probe are for tests
  vendor/psychoscript the script engine of Code Mode; only pkgs/codemode may use it
  tools/iso_test.sh   isolated test runner for one or more members
  tools/e2e/          scripts that run the real programs; MANIFEST.tsv says what each needs
  tools/package/      release builds, Linux packages, the macOS app, INSTALL.md
  tools/ci/           CI tools
  native/macos/       the two Swift capture helpers
  locale/             translation files
  features.toml, roadmap.toml, coverage.md   the feature list, its ledger and the table made from them
  AGENTS.md           Blood language and agent playbook (syntax, deps, patterns)
```

**Do not delete `pkgs/_deps`.** It is a non-library anchor package that keeps
`package.lock` and the workspace's `http` grant (`schedule`) valid, and gives `tls` and `tls.io` their rights: a package
that some member lists itself may have no grant. It is not workspace code you call, but removing it
invalidates the dependency lock and capability grants. The compiler keeps stores and packages outside the
tree, in `BLOOD_CACHE_DIR` or its default cache folder, and frees nothing there by itself unless `BLOOD_CACHE_MAX_GB` is
set. With that limit the end of a build can delete the fetched packages too; fetch them again then. A `.blood/` in the tree is
left over from Blood 0.0.19; delete it.

## Isolated tests (`tools/iso_test.sh`)

`iso_test.sh` copies `_deps`, `types`, `caps`, and the named member folders (from `pkgs/` or
`apps/`) into a private workspace under `${TMPDIR:-/tmp}/blood-iso-<slug>`, generates a
private `package.lock` and store DB, and runs `blood test` on the named members. It is the
recommended way to work in parallel without parsing unfinished sibling packages.

```sh
# Single package
tools/iso_test.sh switcher switcher

# Several packages: pass every internal package they depend on, directly or not
tools/iso_test.sh control-stack control animation auth automation client clock color \
  command engine ingress model persistence playback protocol script switcher titles virtualset wasm

# An app plus its closure (external deps like http come from _deps automatically)
tools/iso_test.sh plugin-host freemix-plugin-host install plugin_api plugins

# VM-only deterministic fiber tests: pass extra args after `--`
tools/iso_test.sh scheduler scheduler clock -- --engine vm

# Disable verdict caching when re-verifying verify.Model verdicts
BLOOD_NO_VERDICT_CACHE=1 tools/iso_test.sh server server clock color ingress model protocol
```

Notes:
- `Tasks.Deterministic` + `SimClock` scheduler/channel tests belong on `--engine vm`.
- Tests that perform host `Fs` effects must run **native** (default engine), not `--engine
  vm`; pure `MemFs` tests can run in either.
- Destination directories are keyed by `<slug>` only, so use a fresh slug for concurrent
  runs.

## Direct targeted `blood check` / `blood test`

Always pass explicit package paths and a `--db` unique to you:

```sh
export PATH="$HOME/.blood/bin:$PATH"

blood check --db "$TMPDIR/db-me" pkgs/engine pkgs/control pkgs/persistence
blood test  --db "$TMPDIR/db-me" pkgs/engine
blood test  --engine vm --db "$TMPDIR/db-me" pkgs/scheduler
```

- **Do not run bare `blood check` or `blood test`** with no package target: the workspace
  loads all members and fails if any sibling package is WIP or empty. Avoid
  `--all-reaching` on a bare target.
- Run **both** `blood check` and `blood test`. Tests only execute tested code; full `check`
  also catches type/effect faults in public helpers that no test calls.
- Never run `blood pkg add`, `lock`, `remove`, or `update` in this shared
  workspace: they write `package.lock`. `blood pkg fetch` is only for a machine or cache folder
  that does not have the packages yet (see Prerequisites). Add only `Dep { ... }`
  lines to your own `package.blood` (see `AGENTS.md`).

## Build and run native executables

For tested containers and codecs, recording limits and direct FFmpeg support,
see [Media compatibility](MEDIA.md). See [Video backends](apps/freemixd/VIDEO.md)
for hardware selection, fallback and how to check which device is in use.

Build from `blood/` with each app's exact `entry`; `tools/package/programs.tsv` lists the entries of all release
programs. The daemon build needs about 10 GiB of memory. Linking `freemix-studio` with its windows needs a Mac.

```sh
mkdir -p dist      # gitignored
blood build --db "$TMPDIR/db-build" freemix_cli_main.main -o dist/freemix-cli
blood build --db "$TMPDIR/db-build" freemixd_main.main -o dist/freemixd
blood build --db "$TMPDIR/db-build" freemix_studio_main.main -o dist/freemix-studio
blood build --db "$TMPDIR/db-build" freemix_capture_node.main -o dist/freemix-capture-node
blood build --db "$TMPDIR/db-build" freemix_dsp_host_main.main -o dist/freemix-dsp-host
blood build --db "$TMPDIR/db-build" freemix_plugin_host_main.main -o dist/freemix-plugin-host
```

Commands to try the programs:

```sh
# freemix-cli — local show lifecycle, persisted across separate processes
dist/freemix-cli demo demo.freemix program.ppm
dist/freemix-cli new studio.freemix --name "Studio Show"
dist/freemix-cli preview studio.freemix 2
dist/freemix-cli cut studio.freemix
dist/freemix-cli fade studio.freemix 30
dist/freemix-cli status studio.freemix --json
dist/freemix-cli render studio.freemix program.ppm --width 640 --height 360
# Another canvas and frame rate. A show runs at 12 to 240 pictures a second. A project file may hold 1 to 240;
# below 12 it does not start with --native-media, at 11 or less it has no sound, and `new` refuses such a rate.
dist/freemix-cli new portrait.freemix --video 1080x1920@60000/1001
# Choose P6 PPM (691,215 bytes at 640x360), PNG or WebP by file extension.

# Closed projects: check, copy, make a template, replace media, join two, keep a list. No daemon may have them open.
dist/freemix-cli project check studio.freemix
dist/freemix-cli project copy studio.freemix sunday.freemix --name "Sunday"
dist/freemix-cli project template studio.freemix plain.freemix    # without addresses and credentials
dist/freemix-cli project relink sunday.freemix --from asset://old.mov --file new.mov
dist/freemix-cli project append sunday.freemix guest.freemix      # adds the inputs, scenes and media of guest.freemix
dist/freemix-cli project recent shows.json add sunday.freemix

# Newsroom starter: four simulated sources, Program on 1 and Preview on 3.
dist/freemix-cli new evening.freemix --newsroom --name "Evening News"
# Optional: embed fonts you have permission to copy and share with the show.
# Supply regular files (TrueType or OpenType, up to 16 MiB each).
# dist/freemix-cli new late.freemix --newsroom --font News.ttf --font-bold NewsBold.ttf
# Without --font-bold the regular file supplies all three weights.
# Each weight counts separately toward the 24 MiB title preview limit.
# FreeMix uses the largest parsed size of each file across the three weights.
dist/freemix-cli status evening.freemix --json
# In Studio, edit the lower third (input 5), ticker (6) and station name (7).
# The station title includes a UTC clock. All titles start off air. Take them
# on separate overlay channels, e.g. 1, 2 and 3, to clear each independently.
# Logical output 1 includes all keys; output 2 carries clean Program.
# Open saved Multiview 1 for both buses and seven inputs in a 3×3 grid.
# Physical displays and stream destinations are left unassigned.

# freemix-studio — AppKit windows on a Mac (--window, --outputs, --projects ...), and a text console over HTTP
dist/freemix-studio --demo
FREEMIX_OPERATOR_TOKEN=... dist/freemix-studio --url http://127.0.0.1:19090 --once status   # needs a running daemon, see below
dist/freemix-studio --help
# --window: Switcher, Scene Editor, Multiview, VJ, Mapping and Color.
# For the newsroom created above, start or rejoin its local daemon:
# dist/freemix-studio --project evening.freemix --window
# --projects opens the project picker. Choose the Switcher, Multiview,
# Replay, PTZ cameras or a particular control page, in English or Spanish.
# In a supervised Switcher, Tools opens a companion on the same show.
# Command-Option-V opens Multiview, Command-Option-R Replay and
# Command-Option-P cameras. Close the companion to open a different
# window. The Switcher keeps its live controls while the companion is open.
# The Tools pages include Layer Designer, Grades, Clocks and Projection
# Mapping. A standalone --url session has no paired control connection.
# In Switcher, open Graphics. Select a key and a source, then Take.
# Selection leaves Preview alone. Off clears just the selected key.
# If the selected source closes, disappears or is replaced, pick a source
# again before Take, Cut in or Swap. Off remains available.
# On a Cut channel, Off lets a playing title finish its exit animation.
# On a channel with a transition, the channel sets the exit time.
# Cut in skips the channel transition. Swap replaces a live key's source.
# Cut off clears the key immediately, even during an exit animation.
# If the result is unconfirmed, check Program before choosing Repeat
# (same command) or Dismiss (no command). Back returns to Switcher.
# If Off is also unconfirmed, resolve it first. The earlier change
# then appears again for review. Studio never repeats it automatically.
# Graphics requires a supervised project so the controls and monitors
# refer to the same daemon. Separate --url and --control do not enable it.
# Arrange swaps two bottom-row tools. Save view and Recall keep one preset per
# tab in workspaces.json beside the console preferences. Recall applies it
# explicitly. Default resets the tab without erasing the saved view.
# Without a preferences path, presets last until this window closes.
# Scene Editor edits a local split layout over Preview. In Mapping choose
# Adjust crop, then Smaller to make room to move the monitor guides.
# Save view keeps the crop position and size. Outputs stay unchanged.
# Color lets you inspect a scope, sample pixels and compare a held frame.
# VJ shows the last four tap intervals. Tap 30–240 BPM, then
# click the BPM to set a one-beat transition. F executes the transition.
# Multiview: Director pairs Preview and Program above eight sources. Grid
# shows the eight sources alone, Quad shows four, Program fills the stage.
# Arrange swaps source positions. Labels, RMS/peak meters and the UTC clock
# stay off air. Lock controls blocks new live commands in this tab and
# cancels queued actions. Commands already sent can still complete.
# Multiview uses a shared JPEG for the first sixteen inputs (160×90 per
# source, up to eight refreshed per update, at most five updates per second).
# Later pages and daemons without the shared picture use rotating stills.
# Preview and Program reuse the live monitor connections.
# Studio checks X-FreeMix-Input and X-FreeMix-Revision on monitor PNGs
# against the status that supplies the tally. Proxies should forward both.
# With only a revision, Studio requires an exact revision match and cannot
# detect a transition finishing between status updates.
# --multiview with --control opens the separate editor for two saved grids
# with up to sixteen cells each. Use it to configure individual cell meters,
# clocks, labels, tally and confidence views for the show.
# To start directly on a control page use --project with --designer,
# --grades, --clocks, --routing, --projection, --highlights, --scripts, etc.
# See --help for all page names and their offscreen variants.
#
# Save a display assignment in Routing & Displays before mapping it.
# Projection Mapping edits that display by ID. Choose a slice and drag
# a mesh point, or enter the values and click Update draft. Undo map and
# Redo map stay local. Confirm Save map twice. An alignment grid replaces
# the picture until you save Picture again. If the assignment changes,
# Reload discards the local draft after confirmation. A presenter launched
# with --display-presenter must be available to see the result live.
#
# Camera movement needs individual VISCA grants. For example, --ptz-window
# --project evening.freemix --ptz 2=192.0.2.4:52381,presets=3. This allows
# movement of input 2 and recall of presets 0 through 2. The project picker
# grants no devices automatically.
#
# In Replay, choose Music or Sound to edit one reel's backing track or clip
# sound. Track names refer to files in the daemon's --replay-music-dir.
# Highlights can edit clips anywhere in a long reel. Console Keys accepts
# actions such as "replay step.-1 id:5" for an off-air player.
#
# To authorize local effects and a MIDI clock for a supervised show:
# dist/freemix-studio --project evening.freemix --window \
#   --visual-plugins /private/show/visuals.json --tempo-midi "Stage clock"
# Use an existing, trusted approval file outside all project bundles.
# Visual effects require the 8-bit pipeline. Open Layer Designer to see
# approved controls for a running effect. FFGL retains its parameter
# numbers. ISF points and colors have separate controls per component.
# --audio-plugins, --lighting, --data-feeds, --input-triggers, --alerts
# and --social each need their own absolute file. --timecode-midi names
# the MTC device. No device or file is selected by opening a page.
# For Import files in Inputs, pass --allow-import /media/intro.mov once
# per media file (up to 64). This does not grant the rest of its folder.
#
# SRT example for a matching stream already saved as target 5 in the show:
# dist/freemix-studio --project evening.freemix --window --allow-stream 5 \
#   --srt-output 5=caller:192.0.2.1:9000 --srt-output-codec 5=hevc \
#   --srt-output-latency 5=120 --stream-track 5:English=aux:A
# H.264 and the project's latency are the defaults. The latency override
# is in milliseconds. --stream-track-codec 5=ac3 changes extra tracks
# from AAC to AC-3. For an input, grant its address with --srt-input and
# select --srt-input-media ID=av|video|audio and --srt-input-channels ID=N
# as needed. For the first stereo pair of each of N audio tracks in
# stream order, replace --srt-input-channels with --srt-input-pairs ID=N
# (1 to 4). Explicit --srt-input-key or --srt-output-key sizes (128, 192
# or 256 bits) require an encrypted route. Keep credentials off the command
# line. Rejoining a running show does not apply new startup grants.

# In --projects, open a private project and choose Allow native media,
# SRT settings, then New target or Edit target. Save the stopped target.
# Reopen SRT settings to approve the output, connection mode, codec and
# tracks. Check the exact address. Enter the caller's stream ID and, for
# encrypted routes, a passphrase. Choose Allow route, Back to project,
# Start Project. Start the stream separately in Outputs.
#
# New and converted targets store only the policy. Studio passes credentials
# through a private pipe to the adjacent freemixd for that launch. Rejoining
# and --daemon overrides are unavailable for this workflow. A pre-existing
# project, its history and its copies may still hold earlier credentials.

# freemix-capture-node — capture node, broker wire, camera/audio routing
dist/freemix-capture-node --help
dist/freemix-capture-node version
dist/freemix-capture-node serve --session-id demo --endpoint local.sock --sim

# freemix-dsp-host — FMDH binary audio DSP host
dist/freemix-dsp-host --self-test
# runs a fixed session and prints a JSON summary; --demo is the same
dist/freemix-dsp-host --demo
dist/freemix-dsp-host --help

# freemix-plugin-host — FMPI framed plugin child host over stdio
dist/freemix-plugin-host --demo
dist/freemix-plugin-host --help
dist/freemix-plugin-host --version
# exit codes: 0 ok, 2 usage, 3 protocol/truncated or lifecycle conflict, 4 stdio

# freemixd — the daemon that runs the show. Here with simulated media, for 10 seconds;
# leave out the last option to keep it running:
export FREEMIX_OPERATOR_TOKEN=$(openssl rand -hex 32) FREEMIX_VIEWER_TOKEN=$(openssl rand -hex 32)
dist/freemixd serve studio.freemix --sim --port 19090 --diagnostic-stop-after 10s
# Without these variables the daemon makes its own tokens and prints the path of the file that holds them
# (access-tokens.json in the web state directory, readable by its owner only). `--token-file FILE` reads such a
# file. The old example tokens `dev-token` and `dev-viewer-token` are refused.
# `rtmp://`, `srt://` and `tcp://` inputs may name their server. The daemon looks the name up before each connection and does not open
# it when it leads to this computer or to a link-local address (169.254.x.x, fe80::). Its `fault` in /api/media/status is then
# `NameRefused`. Write the address of such a camera or server in numbers, and 127.0.0.1 or localhost for one on this computer,
# not the computer's host name: many systems let that lead to 127.0.1.1.
# Web streams (http, https, HLS) go through a gate in the daemon: a playlist or redirect reaches the input's own
# server and public addresses only. `--allow-stream-host HOST:PORT` permits another server on a private network.
# `rtsp://` goes the same way: media comes over that connection unless the project or the camera wants UDP. UDP works with
# an IPv4 camera that sends from the port it names, or names none; packets from anybody else are dropped. Multicast is not
# asked for. `rtsps://` passes it too, over the connection alone. `--record-direct` opens its camera in the same way: by TCP
# first, not by multicast, and with `--allow-stream-host` for a redirect to another private server. FFmpeg 7.1 does not check
# its certificate; 8.0 and later do, and want the authority of a camera that signed itself in `ca_file` of its
# `--network-secret` file. With an FFmpeg that does not check, the daemon refuses such an input instead of opening it
# unchecked. The certificate must name the camera as the input's address does; for a camera reached by IP address that is
# the IP address. FFmpeg up to 9.0 with OpenSSL is not believed to look at that: anyone who holds a certificate and key from that
# authority and can answer at the camera's address then passes as the camera, and FreeMix cannot ask it for more. So give
# the camera's own certificate if the camera signed it itself, or an authority that signs for no other device.
# A login (user, password, bearer, query or stream_key of a `--network-secret` file) goes over `https://`, `rtmps://` and
# `rtsps://` only to a server that FFmpeg checks. Otherwise the input is refused: at the start it alone stays offline, and
# the log says once what would help. FFmpeg with GnuTLS checks (`rtsps://` from 8.0 on). With OpenSSL 7.1 checks no server,
# 8.0 to 9.0 those given by name, and 9.1 also those given by IP address; as a camera can redirect to an IP address, a
# login over `rtsps://` needs 9.1 too. None checks the servers of an HLS playlist. A `bearer` goes along with every redirect of an `https://` server, whatever FFmpeg it is.
# `allow_unchecked_tls` in the file sends the login all the same, for every input that names the file. The file is read when
# the daemon starts, or when the login is admitted; a running input keeps what it was opened with.
# An input without a login plays, with the notice `tls_unchecked` in its status where the server is not checked.
# The last word of an `rtmps://server/app/word` address may be a stream key, so such an input follows the same rule without
# a login too; a file with the server's address and `allow_unchecked_tls` alone gives leave. A key written into an `https://`
# or `rtsps://` address is not protected; put it into the login file.
# `--alerts FILE` keeps the last 100 announcements beside the file, in FILE.history, across restarts.
# `freemix-cli support-bundle` adds the last 300 lines of the daemon's standard error as daemon.log, with known
# secrets, host names and key-like words masked. Read a bundle before you send it.
# While a saved list of blocked chat authors is unread, each approval leaves a line on the daemon's standard error:
# "freemixd: social: TIME: principal-N approved message ID of SOURCE ...". An installed daemon's is in
# `journalctl -u freemix`, or `journalctl --user -u freemix` for the service of one user. The support bundle leaves these lines out.
# While it is running, from another shell with the same variables:
#   curl -H "Authorization: Bearer $FREEMIX_OPERATOR_TOKEN" http://127.0.0.1:19090/api/status
#   curl http://127.0.0.1:19090/api/version   (with the token it also names the release and the protocol)
#   dist/freemix-studio --url http://127.0.0.1:19090
#     (interactive operator console: `status`, `preview 4`, `cut`, `fade 200`, `quit`)
# Restart on the same bundle to verify persisted program/revision recovery.
```

`freemix-cli` exit codes: 0 ok, 1 domain/I-O error, 2 usage. `freemix-cli demo` refuses an
existing bundle; `status --json` is `@derive(std.Json)` machine-readable.

## Local GPIO tally on Linux

For active-high indicator lamps on a trusted workstation, use one
`freemix-desktop gpio` process per bank. This optional adapter uses the
[Linux GPIO character device v2](https://docs.kernel.org/userspace-api/gpio/chardev.html)
on 64-bit little-endian Linux. No controller connection is made by
default. The operator chooses a port, chip number, exact kernel label
and 1 to 16 distinct output offsets. Use only lines already assigned
to indicator lamps. The adapter has no interlock or acknowledgement
from the lamps. Any local process can send to this loopback port.

For example, replace the chip number, label and offsets below with
those of the assigned bank. Use decimal offsets from the chip, in
the same units as `gpioinfo`. Give each bank its own port.

```sh
freemix-desktop gpio 8911 1 lamps 17 2 11 3 7 15
```

Start the daemon with `--control-surface /ABSOLUTE/surface.json` in a
protected folder outside the project. This sample uses the same six
lines. One absolute OSC float, zero or one, controls each lamp.

```json
{
  "version": 1,
  "devices": [{"id":"pins","osc":"127.0.0.1:8911","refresh_ms":500}],
  "lamps": [
    {"device":"pins","output":"/gpio/17","shows":"on-air.1"},
    {"device":"pins","output":"/gpio/2","shows":"preview.2"},
    {"device":"pins","output":"/gpio/11","shows":"overlay.3"},
    {"device":"pins","output":"/gpio/3","shows":"recording"},
    {"device":"pins","output":"/gpio/7","shows":"streaming"},
    {"device":"pins","output":"/gpio/15","shows":"audio.1"}
  ]
}
```

On a MIDI device with the operator role, a button action of `beat.tap`
sets the tempo by tapping. Use `pad.4.8.bar` to launch layer 4, column 8
on the next bar. Configure the grid in Studio before assigning buttons.
For OSC, clock and grid controls require the separate `--osc-clock`
grant alongside the listener and the authenticated press.

On a graphics device, a fader or encoder target of `visual.1.2.wash.0`
controls parameter 0 of the effect named `wash` on scene 1, layer 2.
Use the index shown in Studio. The binding stays tied to that effect key.

A fader of a MIDI controller can be the T-bar of a mix. Its device
needs `"role":"operator"`, and the row goes into `faders`:

```json
{"device":"desk","control":"cc.1.7","target":"tbar.wipe"}
```

`tbar.EFFECT` is the main mix and `tbar.EFFECT.MIX` one of 2 to 16.
Moving the fader away from the end where it rests starts the
transition, the other end takes it, and going back cancels it. After a
take the fader rests at the other end. If somebody else moves or ends
the transition, the fader lets go and takes hold again only when it
passes the place where the T-bar stands. Use a fader without a motor:
nothing is sent to it, and many motor faders then return by themselves.

The last 1/127 of the way counts as the end, on both sides, because many
faders never send their very last value. After connecting, a fader whose
first position is within 3/127 of an end counts as having rested there.
One that is first heard farther in does nothing until it has been at an
end or passes a T-bar that is held.

A pull is made for the picture that stood on Preview when the fader left
its end. If the show had to wait for the project's disk and Preview is
another one by then, or more than a second has passed, nothing goes on
air, and the fader starts again from an end. A take or a cancel that the
show refuses is asked again, first at the next frame and later once a
second, for as long as the fader lies at that end. After three seconds
the daemon's log says that the T-bar cannot be ended, and the critical
alert "T-bar stuck: finish or cancel it" (`tbar_stuck`) stands until the
show holds no such T-bar any more. The statistics count the button
presses and the pulls that came to nothing because they had waited too
long (`surface.dropped_presses`, `surface.dropped_pulls`).

A T-bar that is held but forgotten raises the warning "T-bar left: finish
or cancel it" (`tbar_left`). It comes when nobody has moved the T-bar for
30 seconds and whoever moved it last is gone: Studio closed or lost its
network, the page was closed or hidden, the fader was unplugged, the vMix client hung
up. The daemon's log names the mix, the place and what kind of sender it
was, and the web control room shows the same. It stands until somebody
moves, finishes or cancels the T-bar. An OSC fader sends nothing while it
rests, so with one the warning also comes when a hand holds it still for 30
seconds. Two browsers with the same access token count as one.

Unplugging the fader in the middle leaves the transition held, and every
Cut and Fade of that mix is refused until it is ended. Plug the fader in
again, move it past the place where the T-bar stands and on to an end, or
end it without the fader. `tbar-commit` finishes it with Preview on air
and `tbar-cancel` goes back to Program:

```sh
freemix-cli remote 127.0.0.1:PORT mix tbar-commit 1
freemix-cli remote 127.0.0.1:PORT mix tbar-cancel 1
```

An agent does the same with `mixes.tbarFinish` and `mixes.tbarCancel`.
In Studio, open the page Secondary Mixes and choose Main, the first in its list. It then
has the T-bar of Program: Start T-bar with the chosen effect, drag or use
the keys of the T-Bar menu, then Commit or Cancel. It also takes over a
T-bar that somebody else left. Preview, Cut and AUTO of Program are not on
that page.

The web page `/room` shows every held T-bar with its effect, its place
and who moved it last: a control surface, a web page, an agent, Studio
or the command line. An operator can press Finish or Cancel there,
whoever began the transition. Start T-bar on that page begins one on
Program with the transition chosen beside Auto; the slider then mixes on
air. Letting go of the slider ends nothing, not even at its end: press
Finish or Cancel. If somebody else moves the T-bar meanwhile, the slider
lets go and says so; take hold of it again to go on from the new place.

No T-bar outlives the daemon. After a restart, also after a crash in the
middle of one, Program is the whole picture from before it.

A button can move a PTZ camera (`--ptz` or `--ptz-uvc`) while it is held:

```json
{"device":"desk","control":"note.1.10","action":"camera.left.300.2"}
```

300 is the speed, up to 1000, and 2 the input. `camera.recall.3.2`,
`camera.home.2`, `camera.stop.2` and `camera.go.4` act at once; `go`
returns to the position that virtual input 4 keeps, and `camera.store.4`
keeps one. `store` needs a device with `"role":"graphics"`, the others
`"role":"operator"`. USB cameras have no home and no presets.

Set the button to momentary in the controller, so that it also sends when
it goes up. One that latches moves the camera until it is pressed again,
for a minute at most.

The daemon sends lamp changes immediately. Local `osc` destinations may
choose a `refresh_ms` between 500 and 5000. Use 500 here. The default
5000 is too long for lamps. Silence for 1500 ms clears that line on
the next poll. A backed-up queue is discarded until drained. The
helper requests all lines together, initially low, after fresh feedback.
It retries a missing chip at most twice per second while feedback is
arriving. On a failed write or ordinary shutdown it tries to switch
everything off and releases the bank. If a device is gone, the final
level cannot be guaranteed. On reconnect, only fresh values apply.
The daemon never waits on the device.

## Tally displays on the network

The rows of `tally` in the same file send names and lamps to displays that
understand TSL UMD 3.1 or 5.0:

```json
{"protocol":"tsl-5.0","group":true,"send_to":["239.10.0.5:8900"],
 "from":"192.168.10.4","displays":[{"address":1,"input":1}]}
```

`send_to` takes 1 to 8 numeric IPv4 addresses with ports. Broadcast and
multicast addresses need `"group":true`. A computer with several network
connections sends those by the one the system prefers, which may be the
wrong one. `from` chooses: write this computer's own address on the network
where the displays are. It works in the same way for a device with `send_to`,
which gets OSC. It does not change the way to a single display, nor to the
broadcast address of one network such as `192.168.10.255`: that goes where
the system's routes send it. Only one interface of the computer may have the
address in `from`. If two have it the system takes one and says nothing.

If the computer does not have that address, at the start or later, only this
group goes without tally and OSC: the show and every other display go on. The
daemon's log says so once. Studio's page of control surfaces and
`freemix-cli remote 127.0.0.1:PORT surface list` say "waiting for address"
for as long as it lasts. The daemon looks once a second. When the address is
back it sends everything again, without a restart, and the log says that too.
A cable that is pulled while the computer keeps the address is not noticed:
then nothing arrives and nothing is said. Nor is an address that is lost later
on a computer with `net.ipv4.ip_nonlocal_bind=1`, as some failover setups have
it. On a Mac none of this has been run.

The broadcast address of a network, such as `192.168.10.255`, is no address of
a computer and does not work in `from`. The daemon does not start with it and
names the row. If that network is not there at the start, the daemon cannot
tell, starts, and waits for an address that never comes.

## vMix controllers: where `SetFader` differs from vMix

The vMix function `SetFader` moves the T-bar of the main mix. If somebody
else finishes or cancels that T-bar during a pull, the controller's next
values are answered with OK and change nothing, and the daemon's log says
so once. The controller counts again after it has sent 0 or 255, or after
10 seconds without a value. That 0 or 255 changes nothing either, and
the same value sent again counts only from 10 seconds after the first
one. vMix, as far as we know, would mix back to the old picture there;
we have not tried it on vMix itself.

Two limits. After 10 seconds without a value, the next `SetFader` value
acts on whatever T-bar is there, also on another operator's, and if none
is held it begins to mix the old picture back in. And if the T-bar is
cancelled and started again with the same effect and the same pictures,
with no value in between, the controller moves the new one.

## Recording for editing

Choose either Program slot independently. This example starts two
recordings at the show's frame size and rate. The folder must already
exist and both file names must be unused.

```sh
dist/freemixd serve studio.freemix --native-media --port 19090 \
  --record-program /recordings/program.mkv --record-codec ffv1-422 \
  --record-program-2 /recordings/edit.mkv --record-codec-2 dnxhr-hq \
  --record-on-start
```

For all-intra MPEG-2 use `mpeg2-422` in either slot. All three
profiles use software encoding, limited-range BT.709 at 8-bit
4:2:2 and 24-bit stereo PCM. For ProRes or 10-bit DNxHR name a `.mov`
file and choose `prores-lt`, `prores`, `prores-hq` or `dnxhr-hqx`. Check CPU load and free space at your show
size before using both slots. See [recording formats and recovery limits](apps/freemixd/VIDEO.md#recording-for-editing)
and [offline MOV and WebM export](OFFLINE_EXPORT.md).

## Direct OMT replay

Use an existing network input and select it as a recording camera in
Replay. The launch grants alone leave an unselected camera idle. For
example, these options receive input 3 from a fixed OMT sender.

```sh
freemixd serve /shows/live.freemix --port 8151 --native-media \
  --omt-input 3=192.0.2.10:6400 --allow-replay 3 --replay-vmx 3 \
  --replay-dir /recordings/replay --replay-export-dir /recordings/exports
```

Use separate directories and create the export directory first. The
example IP is a placeholder. Repeat the three input options for each
direct camera. Other cameras can use ordinary replay in the same store.

The receiver keeps the original full progressive VMX1 picture packet,
including alpha or 10-bit data, and the sender's interleaved PCM values.
Each picture requires one FPA1 block at the same 100 ns sender timestamp,
48 kHz, with the floor or ceiling number of samples for that frame rate.
Use stereo or select four channels with `--replay-audio-channels 4`.
The receiver rejects previews, fields, unrecognized encodings, invalid
samples and unmatched blocks. Unsuitable data leaves gaps. It never
switches to a rendered recording. The OMT drop count includes discarded
replay packets and blocks. Source packets must fit the replay segment
and queue budgets. The existing deck and export renderer uses RGBA8.

Each connection anchors its first accepted timestamp to the show clock
and then follows the sender's. When the two clocks have drifted nearly
one picture apart since then, one picture with its sound is left out or
stored twice. That keeps the drift within about one picture and leaves
no hole. A timestamp that repeats, runs backward or is more than two
seconds from the show clock is refused. After one second of refused
pictures replay counts a fault. Restart recording or reconnect after a
sender clock reset.
Restart with the same project, input, route and audio width. A changed
route or recording format for a stored camera requires a separate store.
A named route follows its approved discovery name and IP across port
changes. The store holds an opaque source fingerprint. It grants no
network access. VMX packets stay in the rolling replay files. Direct MP4
recording still has its own codec restrictions.

## DeckLink capture and playout

Use an operator-supplied FFmpeg with DeckLink support. List the available
connectors and progressive modes with
`/opt/freemix/freemix-adapter-decklink --ffmpeg /opt/decklink/ffmpeg list`.
For a 1080p30 show, the following launch options give output 1 the named
connector. Replace `DEVICE` with its listed handle.

```sh
--native-media --device-adapter dl=/opt/freemix/freemix-adapter-decklink \
  --device-ffmpeg dl=/opt/decklink/ffmpeg \
  --device-output 1=dl/DEVICE/out,1920x1080@30:nv12:audio=2,program
```

`--device-ffmpeg` applies only to the matching adapter name. Without it,
the daemon's DeckLink adapter looks for `ffmpeg` in `/usr/bin:/bin`.
The daemon ignores the caller's search path. Give each executable as an
absolute path to a trusted regular file in a trusted directory. Symlinks,
set-ID files and group- or world-writable files are refused. Changing a
file disables affected restarts until a fresh launch approves it.

For a separate key, use distinct listed handles, for example
`--device-output 2=dl/FILL/key:KEY,1920x1080@30:bgra:alpha=straight,graphic:5`.
Both outputs must support the same mode. Use one handle consistently
for each physical port. FFmpeg supplies no lock measurement or camera
timecode over this raw video path. A reference-capable adapter can
report lock. For `:ref=external`, a missing or expired reading yields
`reference_unknown` after three seconds even when pictures continue.
See the [hardware checks](CERTIFICATION.md) for the physical tests.

## Display outputs

A daemon with `--native-media` fills up to two displays, each with a source of
its own:

    dist/freemixd serve show.freemix --native-media \
        --display-output display=index:0,source=program \
        --display-output display=index:1,source=preview,scaling=fit

`--display-presenter` opens the outputs that the project has saved instead.
On Linux this needs an X11 server: the daemon takes `DISPLAY` and `XAUTHORITY`
from its environment, and says at the start which of them is missing or wrong.
A display keeps its ID (`edid:...`, or `x11:` and the name of its socket) over
a restart.

With `mode=current`, the default, FreeMix leaves the display as the desktop has
set it. An exact mode, such as `mode=1920x1080@50`, is set when the output
takes the display, and the display gets its own mode back when the output
leaves it (after two seconds) or the show ends. While it holds, the output's
row says so and names the mode before. Of two rates the nearer one is taken. A
mode is not set, and `mode_fallback` with a reason (`mode_note`) stands in the
row, if the display does not offer it, if it would overlap the display beside
it, if the server refuses it, if another program looks after the display, or if
the display is rotated, scaled, or a part or mirror of another. Interlaced
modes are not offered.

Before it sets a mode, FreeMix writes the display's own one down on the X
server, in a property of the root window (`_FREEMIX_MODE:` and the ID of the
display). If the server does not keep the note, no mode is set. After a crash
the next daemon that uses the displays of that desktop reads it, also if its
outputs are on `mode=current` or on other displays. It gives the display its
own mode back once, at the start and before any output opens, and the row says
so for a minute (`mode_note` `returned`). If that is refused, or the desktop
undoes it, the row says `leftover`, and nothing is tried again before the next
start. An output that wants an exact mode there gets it instead, and the
display its own at the end.

If the desktop changes the mode during the show, or if the display goes for a
moment when its mode is set and comes back with another, FreeMix leaves it so
until the output's mode is edited or the output leaves the display for more
than two seconds. While a screen changes its mode the X server may stand still,
and with it the other display output and a capture of that desktop; Program,
recordings and streams go on.

A display whose cable is out is `display-absent`, also when the desktop leaves
its output on, and opens again with the cable. The desktop can then be seen for
up to half a second. Of two mirrored screens neither is absent while one has
its cable: the other keeps the ID that it had with its cable, and the log says
that it is out. A display with two cables stays `active` with one of them out,
though half of it is dark.
The windows take no key and no click. There is no
output on Wayland alone; under Xwayland the compositor decides what is seen.
The pictures lie in memory that the X11 server reads (MIT-SHM 1.2). Where that
is not to be had, the log says so once for the output and why: the pictures then
go through the connection, and a large display may show fewer of them.
`tools/e2e/x11_output.sh` shows all of this on Xvfb.
## Title data: rules, numbers and dates

`freemixd --data-feeds FILE` fills titles from files, web addresses, databases and pushes. In the file, a field of a
title may have a `rule` that changes the value on its way, and a `fallback`:

```json
{"field": 2, "column": "votes", "kind": "text", "fallback": "–",
 "rule": {"number": {"divide": 1000}, "format": {"decimals": 1, "thousands": ".", "point": ","}, "suffix": " k"}}
{"field": 3, "column": "kickoff", "kind": "text", "fallback": "TBC",
 "rule": {"date": {"pattern": "%d.%m. %H:%M", "utc_offset": "+01:00", "source_offset": "Z"}}}
```

- `format` writes 0 to 6 decimals. Halves round away from zero, unless `number` has the
  `rounding` `truncate`, or `reject`, which shows the fallback instead. So does a value that is no number.
- `date` reads `2026-12-28`, or with a time `2026-12-28T20:15:00+01:00`; with `"input": "seconds"` it reads seconds since
  1970. `utc_offset` is the offset to show.
  - A time that names its own offset is moved from that to `utc_offset`.
  - A time without an offset has `source_offset`. Without `source_offset` it is shown as it is written.
  - A date without a time is a day and is never moved. A spreadsheet cell at exactly midnight arrives as such a date.
- **Daylight saving is not followed.** When the clocks change, times that name an offset, and times with a
  `source_offset`, are one hour wrong on air until `utc_offset` has its new value. For the file this needs a restart of
  the daemon. A mapping that an agent added is removed and added again with the new offset, without a restart.
- A CSV or TSV cell without a rule goes on air as the file writes it: `08`, `1.50`, `1E3`, `2026-12-28`. The rules read it
  as a number or a date. A field of the kind `number` still refuses `1E3`, and then the whole row is withheld from the title.
- A title that follows a row by `key` finds the cell that reads exactly so: `8` finds neither `08` nor `8.0`. When more than
  one row has the key, none is used, and the title data page and `feeds --details` say so. Choosing one of those rows by its
  number is refused too. Correct the source, choose a row whose key is unique, or follow another column that the title
  shows, from the command line: `feed key ID VALUE column:NAME`.
- An agent gives the same words to `data.map` (see Agents below), without a change of the file.

A title of the file may also have `elements`. Each hides one element of the design by one cell of the row:

```json
"elements": [{"element": 4, "column": "live"},
             {"element": 5, "column": "status", "hide_when": "on", "off_word": "no"}]
```

- A cell is off when it is empty, `false`, 0, an empty list, or `off_word`. A column that the source does not have is
  empty, and names are exact (`Live` is not `live`): the preview of the row then says that the source has no such column.
  `hide_when` `off` (the default) hides the element while the cell is off, `on` while it is not.
- `element` is the number in the design. If the title does not have it, at the start or after a design edit, the row is
  written without it and the mapping lists the element as `missing`. When undo brings it back, it follows the newest
  row at once. `data.map` still refuses an element that the title does not have.
- The design does not change: an element that a feed hides still works as a mask, and Studio's Templates page and
  `designs.elements` name the mapping that hides it. It is no undo step.
- Nobody can show a hidden element by hand, also not while the mapping is on hold or its source fails. Ways out: choose
  another row, remove the mapping if an agent added it, restart without the rule, or duplicate the title, because the
  copy shows everything. For a title from a template file only the preview of the mapping's row tells that it is hidden.
- Holding the mapping, a source that fails and a restart keep the last state. Without the rule, the mapping or the
  data feed file the daemon shows the element again.

## Live visuals

The [live visuals guide](LIVE-VISUALS.md) covers beat launches, the
four-layer clip grid, layer modulation, local effect and audio grants,
display routing and lighting. The [test record](TEST-RUNS.md) gives
the exact scope of the completed checks and open certification work.

## Agents: search, call, Code Mode and MCP

An agent that has only a release follows the section "For agents" of `tools/package/INSTALL.md`; `tools/e2e/agent_first_hour.sh` does exactly that.

`freemix-cli` is also the agent entry point. All four forms use one method catalogue, so a method has
the same name, schema, grant and result everywhere.

```sh
# Offline: what can be called. Shows only what the launch options permit unless --all is given.
freemix-cli agent search mixer
freemix-cli agent search --all --limit 20

# One call. `-` reads the JSON arguments from standard input.
export FREEMIX_CONTROL_TOKEN=...            # never in argv
freemix-cli agent call show.get '{}' --control 127.0.0.1:19090

# Code Mode: several calls and the logic between them in one confined program.
freemix-cli code --control 127.0.0.1:19090 --eval \
  'const s = await tools.show.get({}); const i = await tools.inputs.get({ input: s.program }); return i.name;'

# MCP over stdio: the tools execute (Code Mode) and search.
freemix-cli mcp --control 127.0.0.1:19090
```

MCP client entry (the token comes from the client's environment, never from a tool call):

```json
{ "mcpServers": { "freemix": {
    "command": "freemix-cli",
    "args": ["mcp", "--control", "127.0.0.1:19090"],
    "env": { "FREEMIX_CONTROL_TOKEN": "..." } } } }
```

- **Read-only by default.** Writes need `--project ID` (the ID from `show.get`) and one `--grant` per
  area: `switch`, `edit`, `media`, `audio`, `plugins`, `clocks`, `automation`, `record`, `stream`,
  `replay`, `history`, `station`, `pairing`, `calls`; `graphics-read` adds private graphics reads, and `script:ID`
  runs, stops, replaces and removes the script with that number, whatever stands there, also inside a shortcut. `automation` may
  press every shortcut and fire every cue of the show, whatever they contain (a stream start too), except scripts: a script step
  runs only if the launch names it with `script:ID`. What an agent changes needs the grant of each action that the show then does,
  and `history` brings back nothing that the launch could not save by itself.
  `--keymap /FILE` names the console key file it may read. There are no wildcards and no role
  overrides, and nothing an agent sends can change the endpoint, project, token or grants. A grant does not
  widen the token: each method also needs a role, and a refusal names it. The daemon's fixed tokens are viewer, operator
  (which also has the `audio` and `replay` roles) and admin (which has all). Methods with the `graphics` role, which are most
  project edits, undo and most of `graphics-read`, therefore need the admin token. A paired device's token does not
  work here. The table in `tools/package/INSTALL.md` has the token for each grant.
- **Give an agent its own key.** `freemix-cli agent key` prints the agent key of an access token. It has the
  same rights, but the show records what it does as done by an agent. The daemon opens a session with it only for a program that
  says it applies the present rules about grants; `freemix-cli remote` and an older `freemix-cli` get none.
- **Writes are guarded and repeatable.** A mutation names the revision it was planned against and a
  `retryKey`. The same key with the same arguments returns the first receipt; with other arguments it
  is a `conflict`. An error says whether it is `retryable` and whether the outcome is `unknown`.
- **Code Mode** runs JavaScript in an engine written in Blood (`vendor/psychoscript`, wrapped by `pkgs/codemode`), never
  in the daemon and each program in a process of its own: loops, functions, `try`/`catch`, `Promise.all`, dates and
  regular expressions, with top-level `await`. The value of the last line is the result when nothing is returned. A
  program reaches only the catalogue's methods as `await tools.namespace.method({...})`, `await search("words")`,
  `await sleep(ms)` and `await wait_for({...})`, which repeats a read until a field is as wanted. There are no files,
  network, modules or processes. Limits: 64 KiB of source, 1,000 calls, 100 calls a second (more wait), 2 s of
  computing, 16 MiB, an hour with its waits and 256 KiB of result. `--program-calls`, `--program-calls-per-second` and
  `--program-compute-ms` lower three of them for a launch; nothing raises them.
  - That process is `freemix-cli run-program`. On Linux it can open no file, no network and no other process, may use
    256 MiB and 30 s of processor time, and gives way to the show (priority 10). Other systems have only the limits, and
    `mcp` says so on stderr when it starts. If it dies, the answer says why and names the changes without a receipt.
  - Calls run one at a time, those of a `Promise.all` too. A refused call throws, `catch` sees its code and message, and
    the answer lists it in `refused`. A failed program still returns the receipts of what it changed in `completed`.
  - A change that gets no answer is sent again with its retry key for 30 seconds, so it is made once. If there still is
    no answer, the program ends with `outcome_unknown` and names the change and its key in `pending`.
  - A program is kept before each change and each long wait, for a day (32 at most), in `~/.local/state/freemix/programs`
    or under `XDG_STATE_HOME`. If `freemix-cli` ends, `{ resume: "run-..." }` or `freemix-cli code --resume RUN` goes on
    with it; `freemix://programs` lists them.
    The files are sealed with a secret in `seal.key` beside them, and a changed file is refused before any of it is
    read. Only its owner can read that secret, so another user cannot make or change a saved program, but **anything
    that runs as the same user can.** Keeping it in the system's own store (Secret Service, macOS Keychain, Windows
    DPAPI) is a later step.
- **Show scripts** run in the daemon. Save this text file on Studio’s Scripts page and use **Try script** to
  see its effects on a copy of the show. If a transition blocks Preview, this script waits six frames and
  retries once.

  ```text
  needs switch, wait
  let ok = try preview 3
  if not ok
    wait 6
    preview 3
  end
  ```

  A script can name an input in three ways:

  | You write | It means | Use it for |
  |---|---|---|
  | `cut 3` | the third input in the list, whichever that is now | "the third camera on the desk today" |
  | `cut "Camera 3"` | the input with exactly this name; refused once it is renamed | a saved script that people read |
  | `cut id 3` | the input with the ID 3, which the command line, cues and shortcuts take; refused once it is removed | a saved script that must outlive a rename |

  Places move when an input is removed or moved, so a saved script with a place can then mean another input without a
  refusal: with the inputs 1, 2, 4 and 5, `cut 4` puts input 5 on air and `cut id 4` puts input 4 there. An ID is not
  given to another input later. `id` has this meaning only before a number written out and before `of`;
  a variable may still be called `id`. The largest number that a script can write is 9223372036854775808; an input
  with a larger ID goes by its name. A WebAssembly command accepts an unsigned 32-bit ID with length -1.
  To pass any 64-bit ID, use `i64.store` and pass the address with length -2.

  `program` and `preview` as values are places too, and 0 when there is none. They hold for the list as it is in that
  moment: a script that keeps the value over a `wait`, or compares it with a number, can mean another input after the
  list has changed, and nothing is refused. To keep an input, take its ID:

  ```text
  needs switch, state, wait
  let back = id of program
  cut "Replay"
  wait 100
  cut back
  if id of preview == id 3
    preview back
  end
  ```

  `id of program` and `id of preview` give the ID of the input that is there now. An ID goes into every command that
  takes an input, and `==` and `!=` compare it with another ID. It is no number, so there are no sums with it. The
  variable means the same input after the list has changed and after a restart, and a command with it is refused once
  the input is removed. With no input there the script fails; `program` and `preview` are 0 then, so ask first where
  that can be. WebAssembly uses `program_id` and `preview_id` for stable IDs.

  `program 2` and `preview 2` read another mix, 1 to 16 (1 is the main one), and `overlay 1` reads an overlay channel,
  1 to 8. Each is a place, `id of` before it gives the ID, and all need the right `state`:

  ```text
  if overlay 1 == 0
    overlay 1, id of program 2
  end
  ```

  The number is written out, and one out of range is refused when the script is saved. The value is 0 when nothing is
  there, when a mix shows another mix, and for the Preview of a mix that has none.

  Program and an overlay differ while something changes. During a transition `program N` is still the scene that leaves
  and `preview N` what was selected before; both change when the transition ends, with a Stinger at its cut. An overlay
  on its way out already counts as gone, and one on its way in as there.

  Asking for a mix missing from the show stops the run. WebAssembly modules can read the same places and
  IDs through the [state imports](../docs/spec/sdk.md#webassembly-scripts). On the Scripts page,
  open a `.wat` or `.wasm` file, check the declared rights and rehearse the script before running it.

  **Try script**, `script try` and `scripts.try` name the input that each command would take now: `cut 4 ("Camera 5")`.
  A refused command names none. When a script fails they also say why. A second blank in a name is written `\u{32}`, so
  names that differ only in blanks do not look the same. A module can do more than one answer has room for: the first
  lines come, with how many were left out, and how the script ends is still told.

  The log of a real run does not say why a script in text failed. It has `script_failed:runtime:LINE:COLUMN` and no
  more, on purpose: the sentence can name the script's variables and values ("secret is not defined"), and the log
  stays on the disk and goes on after a restart, while the answer of a trial is never saved. Try the script to read
  the sentence.

  `true` means the draft accepted the command. Saving the part and completing playback happen separately.
  A handled conflict or unavailable action returns `false` and still costs one action. You can use a different
  ordinary command immediately. Wait at least one frame before repeating that command or using `try` again.
  An ordinary refusal, a missing right or input, an invalid argument or an exhausted budget still stops
  the run and drops this part’s changes. `scripts.try` lists the refusal in order and `scripts.log` counts it.
  In WebAssembly, import `try_preview` with the same parameters and right as `preview` and an extra
  `(result i32)`, which returns 1 for acceptance and 0 for a handled refusal.
  `page_next 5`, `page_previous 5`, `page_first 5`, `page_last 5` and `page_goto 5, 2` turn a slideshow. Pages count
  from 0 and a turn past either end stays there. Accepted means ordered: the page turns with the next picture, or once
  the slideshow has loaded. After 300 frames, or if the input is closed or removed, the order is dropped: the daemon's log
  and the presenter page say so. Every client hears of a turned page at once (`input list`: `page=3/12`). A restart does not turn a page again. An input that is no slideshow stops the run, also after `try`. A cue has a `page` step.
  Cues and shortcuts can also select Preview, take an overlay off and fade to black or back. In a shortcut that is
  `freemix-cli remote HOST:PORT shortcut add 1 Dark do preview:4 overlay-off:2 to-black:25` (`from-black:25` comes back).
  Overlays that a cue, shortcut, trigger or script puts on or takes off use the transition of their channel.
  A step can say that it cuts instead: in a shortcut `overlay:2:4:cut` and `overlay-off:2:cut`, in Studio's cue editor the
  switch "With transition", for an agent `cut: true`, and in a script the words `overlay_cut 2, 4`, `overlay_off_cut 2`,
  `title_on_cut 4, 2` and `title_off_cut 4`. In WebAssembly they are functions of their own beside `overlay` and the others.
  Cue and shortcut steps that were saved before there was this choice still cut, and the lists say so.
  An overlay that is on or off already as the step asks is left as it is, and the steps after it run.
  An input that is on Preview already may be selected again. While a fade runs nothing can be selected: put
  a wait a few frames longer than the fade first. A cue that another cue fires does not see the Preview which that cue selected.
  A shortcut that is pressed within the last picture before an automatic cue step, from a key, a control surface, a lighting
  desk, OSC or the telestrator, comes after that step, as one that is pressed while the disk is late with it. It is refused if
  the step changed what it depends on: a cut and a GO if Preview or Program changed, a GO also if any media list moved,
  a GO, Back and Skip if that cue list moved, the next or previous clip if the step touched that input,
  a step for the input on `preview` or `program` if that one changed, the way back from black if Program changed, and a
  script always. Everything that names what it changes is carried out: a mute, a title, a take or a fade of a named or the
  selected input, one point more, a stream on or off, and Stop and Reset of a cue list. The statistics count the refused
  presses (`show.refused_presses`), also those of a lighting desk that came while another of its presses was still
  waiting, and say for a minute whose press was not carried out and why (`show.press_notice`).
- **`mixer.meters`** listens to the show's meters for 50 to 3,000 ms and gives peak and RMS levels of each strip.
- **MCP has two tools.** `execute` runs a program. Its description has the rules, one line per namespace and the
  signatures of a few methods, 12 KiB at most. `search` finds the other methods, inside a program too, and answers
  `{ items: [{ path, description, signature }], remaining, next }` with signatures as TypeScript writes them;
  `schema: true` adds the JSON Schemas. A wrong name or field answers with the signatures of what was meant.
- **MCP** answers `2026-07-28` discovery and `2025-11-25` / `2025-06-18` initialization, and advertises
  `{"tools":{},"resources":{},"prompts":{}}`. Nothing it lists changes while it runs, so it offers no
  subscriptions: `resources/subscribe` is an unknown method, and `subscriptions/listen` is acknowledged
  with an empty set.
  - *Resources*: `freemix://methods` (index), `freemix://methods/{domain}` (with input schemas),
    `freemix://code-mode`, `freemix://programs`, `freemix://grants`, `freemix://errors` and `freemix://cancelled`. The method
    resources hold only what the launch grants allow, like `agent search` without `--all`.
  - *Prompts*: `inspect-show`, `plan-change`, `recover-unknown` and `write-program`.
  - *Progress*: an `execute` request with `_meta.progressToken` gets one `notifications/progress`
    per completed call. There is no total, because a program may skip calls.
  - *Cancellation*: requests run one at a time. `notifications/cancelled` drops a request that has not
    started. A running one stops before its next call, also out of a wait; a call already sent is
    finished and never undone. A cancelled request gets no answer, as the protocol demands. What a started tool call had changed is
    in `freemix://cancelled` (the latest 16 at most, until the server exits), with one line on standard
    error. A cancellation is not seen while a single call is in progress, or behind more than 1 MiB of
    waiting input. On Windows it is seen only if it arrives together with earlier input.
  - *Errors*: a failed tool sets `isError` and gives the error object as text and as structured content.
    A request that breaks the protocol gets a JSON-RPC error. Lines and results are limited to 1 MiB,
    nesting to 64 levels and ids to 256 bytes.
- **Search** takes a method path or an operator's words (`go live`, `lower third`, `undo`) and ranks by them (BM25
  over path, words of the name, description and fields). `namespace: "titles"` lists one area.
- `agent-evaluation.md` has ten read-only questions with exact answers for checking an agent.

Besides the in-memory tests, five scripts run the real `freemix-cli` against a real `freemixd --sim` over TCP:
`tools/e2e/agent_smoke.sh` (search, calls, a guarded write and its retry), `mcp_smoke.sh`, `mcp_conformance.sh`
(an independent Python client for the protocol, every method's schema and example, programs that must not run,
cancellation and secrets), `mcp_sdk_clients.sh` (the official TypeScript and Python SDKs and the Inspector) and
`agent_evaluation.sh` (the ten questions). `program_child.sh` tries the process of a program without a daemon, and
`agent_rundown.sh` runs a rundown of ten cues against a daemon with real media. In the first five, replay, ISO
lanes and data feeds are not covered, because `--sim` does not have them.

## Build the Wasm web UI

```sh
blood build freemix.webui --target wasm32-unknown-unknown --emit cdylib -o freemix_webui.wasm
```

- Requires `wasm-ld` (`/usr/bin/wasm-ld` on Linux, or `BLOOD_WASM_LD=<path-to-wasm-ld>`).
- Only `wasm32-unknown-unknown` is supported. The module has **no
  host imports** and exports `memory`, `blood_alloc`, `blood_free`, `fm_web_version`,
  `fm_web_initial_state`, `fm_web_reduce_json`, `fm_web_encode_command`,
  `fm_web_tally_light`, `fm_web_fade_phase`, `fm_web_duration_frames`, `fm_web_mix_gain`.
- In JS, `u64`/`i64` are `BigInt`; convert signed return byte counts with `Number(...)`
  (`-1` invalid UTF-8, `-2` JSON decode, `-3` buffer too small, `-4` invalid command).
  `[u8]` arguments pass `(ptr, size)`. Rebuild typed-array views after memory growth.

Minimal Node host loop:

```js
const bytes = require("fs").readFileSync("freemix_webui.wasm");
const { instance } = await WebAssembly.instantiate(bytes, {});
instance.exports.__wasm_call_ctors?.();
const ex = instance.exports;
const cap = 65536;
const out = Number(ex.blood_alloc(BigInt(cap)));
let n = Number(ex.fm_web_initial_state(out, cap));
if (n < 0) throw new Error(`initial_state failed: ${n}`);
const stateJson = new TextDecoder().decode(
  new Uint8Array(ex.memory.buffer).slice(out, out + n));
// Per message: fm_web_reduce_json(statePtr, stateLen, msgPtr, msgLen, out, cap);
// store result.state, render state.presented_view, execute result.effects against the daemon.
// Release allocations with blood_free (match the exported signature) when finished.
```

Besides Blood, this directory holds shell and Python scripts under `tools/` and the two Swift helpers under `native/macos/`.
