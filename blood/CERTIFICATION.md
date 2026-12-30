# FreeMix: certification by people, devices and other systems

This document lists the evidence for `blood/roadmap.toml` that a sandbox cannot give. It is written so that a person can do each test from this text alone. It was written for commit `40ba30ca` plus the uncommitted working tree of 2026-12-24, 18:00Z.

**Note of 25 December 2026.** The statuses, the known limits and the "engineering work" entries were brought in line with `roadmap.toml` at `45d55f57`. No sitting was held and no script was run for that. Results with a date are of that date, on the tree of that day. Where this text and the `gap` of a row differ, the ledger is newer.

Contents: 0 How to work. Sittings 1 to 12. Index of all 106 rows. Contradictions found. Not found.

Sittings: [1 Mac](#sitting-1-a-mac-with-studio), [2 Phones and Safari](#sitting-2-real-phones-and-safari), [3 Capture hardware](#sitting-3-capture-hardware), [4 Control surfaces](#sitting-4-control-surfaces), [5 Sound](#sitting-5-real-sound-devices-and-headsets), [6 Displays](#sitting-6-displays-monitors-hdr-projectors), [7 Network](#sitting-7-a-real-network), [8 Third parties](#sitting-8-third-party-products-and-accounts), [9 Languages](#sitting-9-languages), [10 Windows](#sitting-10-windows), [11 Security](#sitting-11-security-review), [12 Storage and soaks](#sitting-12-storage-power-loss-and-long-soaks).

[Live visual extensions](#live-visual-extensions) have a separate checklist for VJ-001 through VJ-011.

## 0. How to work

### 0.1 Words used for evidence

- **Real programs**: proven with real programs in a Linux sandbox.
- **Stand-in**: proven only with a scripted or simulated stand-in for the device or service.
- **Type-checked**: the code compiles or type-checks. It never ran.

A script is evidence for a part of a row. It is never acceptance of the row.

### 0.2 Programs

Build all programs from one tree. A CLI and a daemon of different builds fail with "the daemon sent an invalid control record", although both report the same protocol version. Do not use a `--dev` build for pictures, speed or sound: `web_room_show.sh` and `grade_daemon.sh --linear` are known to fail with one.

- Linux: `sh tools/e2e/package_linux.sh` makes the package; `tools/package/INSTALL.md` tells how to install it.
- Mac: see sitting 1.
- FFmpeg and ffprobe must be on the `PATH`.

`freemix-cli doctor` says what is missing on the machine.

### 0.3 The standard launch (P0)

Every sitting uses this. Commands are for a POSIX shell. `R` stands for the remote command from here on.

```sh
umask 077
export FREEMIX_OPERATOR_TOKEN=$(openssl rand -hex 32)
export FREEMIX_VIEWER_TOKEN=$(openssl rand -hex 32)
export FREEMIX_ADMIN_TOKEN=$(openssl rand -hex 32)
export FREEMIX_CONTROL_TOKEN=$FREEMIX_ADMIN_TOKEN

freemix-cli new show.freemix --name "Certification"
freemixd serve show.freemix --native-media \
  --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
  --record-program "$PWD/program.mp4"
```

In a second terminal with the same four variables:

```sh
R="freemix-cli remote 127.0.0.1:8871"      # in zsh write ${=R} instead of $R
$R status
$R record start 1 --wait
$R stats
```

Without your own tokens the daemon makes some and prints the path of the file that holds them.

Files, cameras, sound devices and addresses are never opened just because the project names them. They need an option at the launch, or an admission while the show runs:

```sh
freemixd serve show.freemix --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
  --admissions "$HOME/freemix-admissions.json" --admission-folder "$HOME/media"
$R source admit cam1 camera KEY 1920x1080@30 mic=KEY
$R source list
$R input add 3 "Camera 1" admission:ID
```

`KEY` is the device key that `freemix-capture-node cameras` or `audio-inputs` prints; `ID` is the number that `source list` shows.

### 0.4 Pages on a network (P1)

```sh
freemixd serve show.freemix --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
  --web-listen 0.0.0.0:8443 --web-tls --web-host mixer.local --web-host 192.0.2.10 \
  --web-mdns-name mixer --web-state-dir "$HOME/freemix-web" \
  --locale-dir "$PWD/blood/locale"
```

Start it in the root of the repository; in `blood/` the last option is `--locale-dir "$PWD/locale"`. Replace `192.0.2.10` by the machine's address. The daemon prints `FREEMIXD_WEB_TLS ... ca_fingerprint=...`. `blood/apps/freemixd/WEB_HTTPS.md` tells how each kind of device trusts that authority. Compare the fingerprint before you trust it. Pair a device in Studio, page Devices (`freemix-studio --outputs --pairing --control 127.0.0.1:8871`).

### 0.5 What to write down each time

1. Row id, sitting and step number, date.
2. The commit and the output of `freemixd --version`.
3. Maker, model and firmware of every device; name and version of every other program and system.
4. The exact commands, without tokens, keys or passwords.
5. What was seen or measured, and the limit it is held against.
6. The recording, and a support bundle: `freemix-cli support-bundle out.zip --control 127.0.0.1:8871 --project show.freemix`.
7. Pass, fail or not judged. "Looked fine" is not a result.

Do not write a person's name, an address or an account into the evidence.

### 0.6 Engineering runs

The [working-tree test record](TEST-RUNS.md) gives the environment,
measurements, reproductions and open failures for the current development
pass. Use it to plan a sitting. It does not sign off a device or a release.

### 0.7 Known faults that would spoil a judgement

- **Replay at 100 % repeated and skipped pictures** in `828aee5d`. The ledger now records 108 exact plays at 50, 100 and 200 % (`replay_speed.sh`, three passes on an optimised daemon). Judge replay motion with an optimised build only.
- **An RTMPS or HTTPS input given by IP address, through an FFmpeg before 9.1 built with OpenSSL,** is not checked against its certificate: with a login it is refused, without one it plays with the notice `tls_unchecked`. Use names.
- **The capture node's `--speaker`** has run on Linux only. On a Mac it is type-checked and met a simulated device.

---

# Sitting 1. A Mac with Studio

**Bring**

- One Apple-silicon Mac with macOS 14 or later, and one with macOS 13.3.2 if older systems are to be claimed. 13.3.2 is the lowest that the app bundle accepts; the browser helper needs 14.
- A second account on it, or a fresh machine, for the first-start questions.
- A USB camera with a microphone, headphones, a second display, a mouse with extra buttons.
- For signing: an Apple Developer account, a "Developer ID Application" certificate and a saved `notarytool` profile.

**Install**

- Xcode Command Line Tools, FFmpeg with libx264, the Blood compiler. Swift 6 for `hui_reference.sh`.

**Time-independent preparation**

1. Build into one folder, as `blood/apps/freemix-verify/README.md` describes:

   ```sh
   cd blood && mkdir -p dist
   blood pkg fetch      # once for each machine
   blood build --db "$TMPDIR/studio-db" freemix_studio_main.main -o dist/freemix-studio
   blood build --db "$TMPDIR/studio-db" freemixd_main.main -o dist/freemixd
   ```

   Build `freemix-cli`, `freemix-capture-node` and `freemix-verify` into the same folder in the same way. Put `dist` first in the `PATH`.
2. Build the two Swift helpers from `native/macos` (run from `blood/`):

   ```sh
   N=native/macos
   xcrun --sdk macosx swiftc -O -target arm64-apple-macosx13.0 $N/CameraHelper.swift -o dist/freemix-camera-helper \
     -Xlinker -sectcreate -Xlinker __TEXT -Xlinker __info_plist -Xlinker $N/Info.plist \
     -framework AVFoundation -framework AudioToolbox -framework CoreMedia -framework CoreVideo
   xcrun --sdk macosx swiftc -O -target arm64-apple-macosx13.0 $N/ScreenCaptureHelper.swift -o dist/freemix-screen-helper \
     -framework ScreenCaptureKit -framework CoreGraphics -framework CoreMedia -framework CoreVideo
   ```

3. Make a show with: four inputs, one of them a camera; a scene with a camera layer; a second scene without a grade; a title; a media list; a cue list; a replay input; a `.cube` file under `assets/looks`.
4. Start it with P0.

**Scripts.** `sh tools/e2e/mac_sitting.sh org.example.studio 1.0.0 1`, in `blood/`, builds every program of the app, puts the app together, runs `doctor` and the three smoke scripts from it, and tries the launch agent's start script. `blood/tools/package/macos/sign.sh` signs and notarises. Both **were written without a Mac and never run on one**; only the refusals of `sign.sh` and the places of the files were tried, on Linux. Read them before use and treat their first run as part of the test.

## 1.1 Every Studio window and page

Rows: IN-006, IN-011, IN-013, IN-014, IN-026, IN-027, SW-005, SW-006, SW-013, SW-019, GX-001, GX-002, GX-005, GX-011, AU-001, OR-006, RC-004, RC-005, RC-010, RC-012, RC-013, RC-015, RC-016, RC-017, RC-018.

**Already proven.** The page models are tested without a window (`studio pages:` and the page tests under `blood/apps/freemix-studio`). `studio_rejoin.sh` proves launch, crash and return without a window. On Apple M5 the three native `pkgs/desktop` tests matching `AppKit` passed, including an offscreen window resize and a take with a simulated HTTP service. A person still needs to try the visible windows.

**Need.** The preparation above. VoiceOver (Command-F5).

**Open the pages.**

```sh
freemix-studio --outputs --control 127.0.0.1:8871 --lang en
```

This opens the Outputs window. Each page is in the menu **Outputs**. Its own commands are in the menu **Actions**, in a submenu for the page. The menu **Help** changes the language and holds Explain This Control (Control-Command-H), Explain Next Control (Control-Command-N), Explain Previous Control (Control-Command-B) and Save Support Bundle.

**Steps, for every line of the two tables below**

1. Open the page by its menu item, then again by its key, then by its option. All three must show the same page.
2. *Appearance.* Look at the smallest window size, at the normal size and at full screen, light and dark. Nothing overlaps or is cut off. Text stays readable.
3. *Work.* Do what the last column says and check it on Program, with `$R status`, or in the recording.
4. *Keyboard.* Turn on full keyboard access. Tab goes through all controls in reading order. The focus is always visible. No control traps it.
5. *VoiceOver.* Every button and field has a name, a value and, when it is off, the reason, in the language of Studio.
6. *Hover.* Every control says what it does, its key, and why it is off.
7. *Spanish.* Choose Español in Help, repeat 2, 5 and 6. All 8,211 Studio entries in the 27 December export have Spanish text. Record any English that still appears, including in tooltips and disabled controls.
8. *Right to left.* Start with `--lang ar --locale-dir blood/locale`. The Arabic draft covers 6,573 of 8,211 Studio entries. Check layout, reading order, untranslated English fallbacks, and mixed-direction names and measurements. Record omissions for review.
9. *Loss.* Stop the daemon with Control-C while the page is open. The page must say that it is not connected, and must not show old values as live. Start the daemon again; the page returns.

A picture of each page without a window is made with the option and `-snapshot`, for example `freemix-studio --control 127.0.0.1:8871 --grades-snapshot grades.png`. That is a help for comparing. It does not replace looking at the window.

| # | Page (Spanish name) | Key | Option | What to do on it |
|--:|---|---|---|---|
| 1 | Recorders & Streams (Grabación y emisión) | Cmd-O | `--outputs` | Start, stop and retry a recorder and a stream, one by one and as a group. The state shows running only when it runs. |
| 2 | Routing & Displays (Rutas y pantallas) | Cmd-D | `--routing` | Set outputs 1 to 4 to different sources; set a display (sitting 6). |
| 3 | Secondary Mixes (Mezclas secundarias) | Cmd-K | `--mixes` | Cut and fade a mix; pull its T-bar halfway, back, and through. |
| 4 | Stingers (Cortinillas) | Cmd-G | `--stingers` | Set up a slot, set the cut frame, fire it. |
| 5 | Playlist (Lista de reproducción) | Cmd-P | `--playlist` | Change the order, set a start by the clock, start, pause, next. |
| 6 | Inputs (Entradas) | Cmd-I | `--inputs` | Add, import, group, rename, reorder, pause, close and remove. Undo each. |
| 7 | Shortcuts (Atajos) | Ctrl-Cmd-1 | `--shortcuts` | Save a shortcut and fire it. Try a key that is taken. |
| 8 | Layer Designer (Diseño de capas) | Ctrl-Cmd-2 | `--designer` | Drag, scale, crop, turn and mask a layer with the mouse and with the trackpad. It snaps to the safe areas. Numbers and picture agree. (SW-006) |
| 9 | Titles (Títulos) | Ctrl-Cmd-3 | `--titles` | Edit a field, see the draft, take it, take it off air. |
| 10 | Audio Mixer (Mezclador de audio) | Ctrl-Cmd-4 | `--mixer` | Faders, mute, solo, aux sends; meters move. |
| 11 | Cues | Ctrl-Cmd-5 | `--cues` | Go, back, skip, hold, release, stop. |
| 12 | Keyframes (Fotogramas clave) | Ctrl-Cmd-6 | `--keyframes` | Set, move and retime keys; change a curve; scrub. (GX-011) |
| 13 | Guests (Invitados) | Ctrl-Cmd-7 | `--guests` | Open the lobby, invite, admit, talk, remove. |
| 14 | Replay Angles (Ángulos de repetición) | Ctrl-Cmd-8 | `--quad` with `--url` | Four angles run together and on the same moment. |
| 15 | Virtual Set (Set virtual) | Ctrl-Cmd-9 | `--virtual-set` | Move the camera between presets. |
| 16 | Audio Plugins (Plugins de audio) | Ctrl-Cmd-A | `--plugins` | Order, bypass, change a value, restart. |
| 17 | Devices (Dispositivos) | Ctrl-Cmd-C | `--pairing` | Pair a phone with the QR code; revoke it. |
| 18 | Clocks (Relojes) | Ctrl-Cmd-T | `--clocks` | Up, down, time of day, media, replay deck and recorder clocks. (SW-013) |
| 19 | Mic Mix (Mezcla de micrófonos) | Ctrl-Cmd-M | `--mics` | Make a group; watch the gain sharing. |
| 20 | Scoreboard (Marcador) | Ctrl-Cmd-G | `--scoreboard` | Score, period and game clock reach the title. |
| 21 | Settings (Ajustes) | Ctrl-Opt-Cmd-1 | `--settings` | Export; import with a conflict; preview it; look in the file for secrets. There must be none. (RC-013) |
| 22 | Grades (Color) | Ctrl-Opt-Cmd-2 | `--grades` | See 1.2. |
| 23 | Strip DSP (Procesado) | Ctrl-Opt-Cmd-3 | `--dsp` | Gate, equaliser and compressor are heard. |
| 24 | Triggers (Disparadores) | Ctrl-Opt-Cmd-4 | `--triggers` | Make a rule; use the place menu; arm it; it fires once. (IN-027) |
| 25 | Overlays (Superposiciones) | Ctrl-Opt-Cmd-5 | `--overlays` | All eight channels: source, transition, length, queue, per-output choice. (SW-005) |
| 26 | Highlights (Resúmenes) | Ctrl-Opt-Cmd-6 | `--highlights` | Trim, order and play clips. |
| 27 | Cue Editor (Editor de cues) | Ctrl-Opt-Cmd-7 | `--cue-author` | Write a list with a delay and an overlay; preview it; run it on page 11. (RC-017) |
| 28 | Media Lists (Listas de medios) | Ctrl-Opt-Cmd-9 | `--media-lists` | Edit items and cue them. Lengths, the total and the search are right. (IN-006) |
| 29 | Templates (Plantillas) | Ctrl-Opt-Cmd-0 | `--templates` | Draw text and shapes; tab **Mask**; import an SVG of up to 4 MiB; one with too much detail is refused. (GX-001, GX-002, GX-008) |
| 30 | Browser Pages (Páginas web) | Ctrl-Opt-Cmd-B | `--browser` | Click and type on a page. (IN-013) |
| 31 | Data Feeds (Fuentes de datos) | Ctrl-Opt-Cmd-E | `--feeds` | Preview a row, step, resume after an edit by hand. (GX-005) |
| 32 | Control Surfaces (Superficies de control) | Ctrl-Opt-Cmd-J | `--surfaces` | Learn and bind a control (sitting 4). |
| 33 | Capture Nodes (Nodos de captura) | Ctrl-Opt-Cmd-C | `--capture-nodes` | Approve and revoke a node; the codes can be compared. |
| 34 | Statistics & Alerts (Estadísticas y alertas) | Ctrl-Opt-Cmd-Y | `--statistics` | Change a rule, acknowledge an alert, save a bundle. (RC-015) |
| 35 | Scripts (Guiones) | Ctrl-Opt-Cmd-W | `--scripts` | Save, run, watch the log, stop. (RC-010) |
| 36 | Console Keys (Teclas de consola) | Ctrl-Opt-Cmd-G | `--console-keys` | See 1.3. |
| 37 | Intercom & Output Patch (Intercomunicador y salidas) | Ctrl-Opt-Cmd-V | `--intercom` | Open a talk channel; put a bus on a device channel. |
| 38 | Presenter (Presentador) | Ctrl-Opt-Cmd-Z | `--presenter` | Slide on air, next slide, notes, clock; turn pages. (IN-014) |
| 39 | Admitted Sources (Fuentes admitidas) | Ctrl-Opt-Cmd-P | `--sources` | Admit a file and a camera to the running show; revoke. (IN-026) |
| 40 | Headphones (Auriculares) | Ctrl-Opt-Cmd-H | `--headphones` | Source, level, dim, mute and cues. |

The keys come from `page_key` in `blood/apps/freemix-studio/native_pages.blood`. Ctrl-Opt-Cmd-8 is left out on purpose. The menu must show the same keys.

Other windows:

| Window | How to open | What to do |
|---|---|---|
| Project picker | `freemix-studio --projects`, or double-click the app | New, open, open recent, a project whose media is missing, relink. (RC-012) |
| Switcher | `freemix-studio --window --url http://127.0.0.1:8870` | Program and Preview monitors move. 1-8 preview, Space cuts, F fades, T style, D speed, B black, Shift+1-8 overlays, Shift+R record, Shift+S twice streams, Command-D devices. |
| Multiview | `freemix-studio --multiview --control 127.0.0.1:8871` | Click an input for Preview; edit both grids; clocks and tally. |
| Replay | `freemix-studio --replay --control 127.0.0.1:8871` | Marks, both players, playlists, reels, exports. See 0.7. |
| Display and clip settings, producer panel | they open from the pages and windows above | Same checks. Which control opens each: not found in the notes; write it down. |
| Supervised show | `freemix-studio --project "$PWD/show.freemix" --outputs` | Force-quit Studio. The show goes on. Start the same command: Studio takes control again. |

**Pass.** Every cell of both tables done, no crash, no control without a name, and every action seen on Program or in the state. Write down one line for each page and language, with a picture of every fault.

**Script.** None for windows. `studio_rejoin.sh` covers the last line without a window, on Linux.

## 1.2 The Grades page

Row: SW-019.

**Already proven.** `grade_daemon.sh` and `grade_daemon_linear.sh` judge `.cube` import, all curves and keyframed grades of a real daemon against FFmpeg's LUT filters and the ASC formula. The page model is tested. The window is only type-checked.

**Need.** The show of the preparation; Program recording runs.

**Steps**

1. Open the page at the smallest size and at full screen, English and Spanish, light and dark.
2. Type exposure 1, then 1.5, then -2. The draft follows each key, the cursor stays in the field, one Undo takes back a whole number. Type `abc`: the field says what it needs and Apply is off.
3. Press each -, + and 0 button beside the five values. Field and draft agree.
4. Apply on a target that is on air. The first press asks "Sure?". The second within a few seconds changes Program. After a long wait it asks again.
5. Grade on and off, Store A and B, Show A and B, Copy, choose another target, Paste. The picture on air matches the button each time.
6. Wheels, curves, LUT. Tab goes in reading order. The curve `0,0 40,30 100,100` is taken. A falling input is refused with a sentence. "By hue" and "by channel" swap the fields.
7. Open CDL and Save CDL. The file panel opens over the window. Cancel changes nothing. A saved file opens again with the same wheels.
8. Import a good LUT, then one cut short in a text editor. The sentence says that values are missing, in both languages, and is not cut off.
9. Open the picture on a layer with exposure keys and play. The saved half and the scopes follow the playhead; the saved column shows the diamond and the value of that moment. Move the split; change the view and the scopes.
10. On Keyframes, take the same layer with a curve in its grade. "Curve red %, point 2" and the like are offered and move the picture. Without curves they are not offered.
11. VoiceOver reads a name for every button and field, in the language of Studio.

**Pass.** All eleven. **Script.** The two above cover the picture, none the window.

## 1.3 Keys, mouse and system-wide keys

Rows: RC-004, SW-001 (keyboard part).

**Already proven.** `keymap_daemon.sh`: a key file edited by the CLI and an agent drives the real daemon through Studio's session code. Notes say it passed three rounds. `keys_x11.sh` and `keys_gnome.sh` press system-wide keys on real Linux desktops: both passed on 24 December, three rounds. On the Mac the code (`RegisterEventHotKey`) is only type-checked.

**Need.** A keyboard, a mouse with extra buttons, a second program such as a text editor.

**Steps**

1. Make a key file: `freemix-cli keymap "$PWD/keymap.json" template freemix`, then `freemix-cli keymap "$PWD/keymap.json" list`.
2. On page 36, import it. Set a key for Cut, a two-step chord, a mouse button and the wheel. Try to set a key twice: it must be refused.
3. Press each. Watch Program. Hold a key: it must not repeat unless you allowed it.
4. Type in a text field of Studio. No shortcut may fire.
5. Set `page=system` for F6: `freemix-cli keymap "$PWD/keymap.json" set F6 cut page=system`. Bring the text editor to the front. Press F6. Program cuts. The editor gets no key.
6. Quit Studio. F6 belongs to the editor again.
7. Export the file, import it on another Mac with another keyboard layout, repeat 3.
8. During a two-second fade, press the Cut key. Compare what Studio shows with `$R status`.

**Pass.** Each press acts once. State in Studio, the CLI and on Program is the same after each step. No key is lost or taken while another program is in front, except the system-wide ones. **Script.** `keymap_daemon.sh` for the logic; no script for real keys on a Mac.

## 1.4 Metal

### Vulkan compute probe

On 26 December 2026 the Blood 0.0.23 development build of `freemix-gpu-probe`
opened the integrated Apple M5 on macOS 27.3 arm64 through MoltenVK 1.4.2
(Vulkan 1.1.357). On one 1920×1080 RGBA picture, inversion matched all
8,294,400 bytes of the CPU result. With a 33-point tetrahedral 3D LUT,
1,868 bytes differed by one code value and all other bytes matched. Both
kernels preserved every alpha byte. This checks compute and readback.
Sustained frame rate, concurrent outputs and device recovery remain untested.

From `blood/`, set `MVK_LIB` to the directory containing the macOS
`libMoltenVK.dylib` from the [MoltenVK release](https://github.com/KhronosGroup/MoltenVK/releases/tag/v1.4.2).
The tested `MoltenVK-macos.tar` had SHA-256
`f95765a6229cb7b915990a2890ce12ebe36a730b021545d3d52ae69ce4c4024e`.

```sh
DB=$(mktemp -d)
blood check --db "$DB/store" pkgs/vulkan apps/freemix-gpu-probe
blood test --db "$DB/store" pkgs/vulkan --engine native
blood build --dev --db "$DB/store" freemix_gpu_probe.main -o "$DB/probe"
MVK_CONFIG_FAST_MATH_ENABLED=0 DYLD_LIBRARY_PATH="$MVK_LIB" "$DB/probe"
```

Require a hardware device in the first line, `ok` and exit 0. Exit 3
means the loader or compute device was unavailable.

For the compositor, run each comparison once with the same probe:

```sh
for job in picture bytes reuse; do
    MVK_CONFIG_FAST_MATH_ENABLED=0 DYLD_LIBRARY_PATH="$MVK_LIB" "$DB/probe" "$job" || exit 1
done
```

On 26 December the M5 passed all 39 linear-light scenes. All 300 eight-bit
scenes matched the CPU byte for byte. Reusing the same stages for eight
changing pictures in each mode passed both comparisons. The stages declined
an interlaced input and an unsupported SMPTE 170M conversion, then handled
the next supported picture correctly. Linux `tools/e2e/gpu_probe.sh` also
passed these checks on Mesa llvmpipe with the Vulkan validation layer.
Only the M5 run used hardware. Neither run measured a live show.

### Isolated Vulkan helper

From `blood/`, use a private build directory and the MoltenVK directory
from the probe above. The rig starts the production helper and compares
the output of each order with the CPU compositor.

```sh
blood build --db "$DB" freemix_gpu_main.main -o "$DB/freemix-gpu"
blood build --db "$DB" freemix_gpu_rig.main -o "$DB/freemix-gpu-rig"
MVK_CONFIG_FAST_MATH_ENABLED=0 DYLD_LIBRARY_PATH="$MVK_LIB" \
    "$DB/freemix-gpu-rig" "$DB/freemix-gpu"
```

On 26 December the Apple M5 helper accepted four 65×37 frames. All 38,480
returned bytes matched. It declined the bilinear overlay on frame 1236,
so the rig used the CPU for that frame. The next two frames ran on the
device. The rig confirmed that the child exited and released its slot.

To exercise discovery from a macOS app directory, put the two executables
in `Contents/MacOS` and the verified `libMoltenVK.dylib` in
`Contents/Frameworks`. Run `Contents/MacOS/freemix-gpu-rig --installed`.
The rig locates the helper beside itself, uses `/` as the child directory
and supplies only the fast-math setting and process supervision marker.
This passed the same five comparisons on the M5. It assumes a trusted
installation directory. Signing and redistribution remain separate checks.

For a serial 1080p transport comparison, build both programs with
`--release` and run `freemix-gpu-rig --installed-hd`. It requires the
hardware handshake, checks all 8,294,400 bytes per frame, and reports
device and CPU nanoseconds. The device interval includes the mailbox,
copies and child round trip. Both intervals exclude input generation
and the final byte comparison. Keep the cold frame separate from the
next 30 and report the 29th sorted warm sample as p95.

On the M5 the cold frame took 15.05 ms through the helper and 1.20 ms
on CPU. Warm medians were 11.82 and 1.17 ms; p95 was 12.52 and 1.25 ms.
All 31 comparisons matched. The CPU cost falls below the 4 ms threshold
for offload. Keep this two-layer scene on CPU. These measurements cover
one serial scene and exclude concurrent show work. They were taken while
the helper still received the inset as a picture of the whole canvas. It
receives it at half that width and height, a quarter of the bytes, so the
helper's times must be measured again before they are quoted.

On macOS the two processes copy pixels through pipes. On Linux they share
a sealed input region and a separate output region. `gpu_helper.sh` uses
a separate test executable for software Vulkan and simulated failures.
The production helper accepts only integrated or discrete GPUs. This test
does not measure frame deadlines in the daemon or enable GPU rendering
for a show.

### Metal compositor

Rows: IN-008, IN-020, SW-009, GX-002, GX-011 (Metal output).

**Already proven.** On 26 December 2026, Apple M5, macOS 27.3 arm64, Blood 0.0.23, all ten `pkgs/metal` tests passed natively. They include GPU/CPU pixel comparisons, scene placement, upload reuse and memory release. One 60-frame 1080p test averaged 1,342 µs per frame including two uploads and readback (529 µs GPU time). This measures the compositor alone. The full show and Linux comparison below remain open.

On 27 December (UTC), the working tree based on `b8d67bc14` passed 11 native Metal tests on the same M5. The CPU and GPU agreed byte for byte on 160 generated scene plans and another 16 bilinear cases covering masks, crop edges and all four blend modes. The 60-frame test averaged 1,196 µs including transfers and 379 µs on the GPU.

A separate M5 run on 27 December compared the linear RGBA32F light wrap and over operation with CPU rows at 31×17. Six reaches and three gains covered bright and negative light, transparency and border clamps. Absolute differences were at most 0.000006 for RGB and 0.0000002 for alpha. The test asserted those bounds. Three pooled buffers served 18 composites, and trimming released them. Disabled, invalid and truncated requests left host output untouched. This small-frame check gives no 2160p timing verdict.

For 8-bit layers, 60 key and effects plans agreed byte for byte with
the CPU on M5. Three shapes including a single row and column, four
keys and five combinations of clipping, edge refinement, despill and
effects reused two buffers. A separate test took a 512×512 crop through
a spatial key and two effects with one upload. Disabling Metal produced
the same bytes. Where a polygon must cut between key and effects, the
renderer kept that order. Check sustained 1080p30 output with moving
hair, glass and shadows on the actual camera in sitting 3.4.

The shared recording conversion also kept at least 860 of 877 levels
in synthetic SDR, PQ and HLG P210 ramps. Require the same limit on
decoded ISO and saved delay files using `deep_islands.sh` with the
[10-bit options](apps/freemixd/VIDEO.md). The ramp at the encoder input
does not measure compression or the speed of live recording.

The same M5 passed twelve linear Fly and CrossZoom comparisons at 37×19. CPU and Metal use the same horizontal and vertical sample indices and interpolation weights. The tests require absolute differences of at most 0.000004 in RGB and 0.0000003 in alpha, including transparency and light above white. Four pooled buffers were sufficient. A separate live-renderer check required agreement within 0.000001, verified fallback without Metal and kept turns on CPU rows. These are correctness checks at small sizes.

The live renderer's `generated sources:` tests compared seven changing frames of colour and bars and twelve frames of a still against the CPU. The Metal counters recorded zero source uploads for the generators and two for the still, one on first use and one after a one-byte edit. The check uses the renderer's own upload counter. A full show with recording and an Instruments trace are still outstanding.

From `blood/`, with a private store, run:

```sh
DB=$(mktemp -d)
blood check --db "$DB/store" pkgs/metal pkgs/desktop
blood test --db "$DB/store" pkgs/metal --engine native --show-output
blood test --db "$DB/store" pkgs/live_video --engine native -k 'generated sources:' -k 'fast renders' -k 'GPU linear moves:'
blood test --db "$DB/store" pkgs/desktop --engine native -k AppKit
```

**Media hardware.** `sh tools/e2e/codec_survey.sh --require apple` requires H.264 encode and decode. On the same Mac, FFmpeg 9.1 produced and decoded four moving frames per trial with VideoToolbox for H.264, HEVC (8 and 10 bits) and ProRes 422. AV1 (8 and 10 bits) decoded through VideoToolbox; encoding used software. Encode trials disable software fallback on Apple. Decode trials require a device frame and download it. These trials cover FFmpeg on this host; they do not establish sustainable stream counts or GPU use by a show.

**Local clip timing and colour.** The AVI test reads packet and decoded
picture timestamps independently. A 25 fps MPEG-4 fixture with MP3 has
picture timestamps 0, 2, 3, …, so a seek to 40 ms must still show picture
zero. The PCM control advances at 40 ms. Both files are checked against
linear audio decode within one sample, including two trimmed loops. Seeking
can decode up to five seconds of preceding material to recover the held
picture and cut the sound at the requested sample.

On a deep canvas the managed RGBA tests alternate limited and full-range
BT.709 bars in FFV1/Matroska and H.264/MP4 clips. They check black, white,
red, alpha and the linear and sRGB transfer tags across all 20 pictures.
Run with `FM_REQUIRE_FFMPEG=1` to require the fixture encoders:

```sh
FM_REQUIRE_FFMPEG=1 blood test --db "$DB/store" pkgs/live_source --engine native -k 'managed RGBA:' -k 'MPEG-TS and AVI'
```

For GIF and APNG, run the same command with `-k 'animated clips:'` as
the only filter. At 25 fps the four source pictures last 2, 3, 1 and 1
frames. The test seeks inside the second picture and checks two trimmed
loops, including GIF transparency and APNG straight alpha. A second clip
lasts 7.28 seconds. Seek to 6.56 s, then back to 6.08 s: picture 150
must still be on screen for the last of its three ticks. Both seeks
exercise the five-second preroll limit.

The FreeMix recording test separately passed for H.264 and HEVC on that Mac. It wrote MP4 through the live sink, decoded all 45 pictures in each file, checked the flash at frame 30 and compared the sound onset within 480 samples at 48 kHz. To require both encoders:

```sh
FM_REQUIRE_VIDEOTOOLBOX=1 blood test --db "$DB/store" pkgs/live_sink --engine native -k 'VideoToolbox:' --show-output
```

For [local hardware decoding](apps/freemixd/VIDEO.md), run:

```sh
FM_REQUIRE_FFMPEG=1 blood test --db "$DB/store" pkgs/live_source --engine native -k 'hardware decode:' --show-output
```

Check the device and outcome printed by the rotated-clip test. On the M5,
Auto selected VideoToolbox without falling back, and explicit VideoToolbox
reached the end. Seeking 200 ms into a rotated H.264 clip produced the same
15 pictures and sound as software. The other four named devices failed
without returning a picture. A passing test with software fallback alone
does not establish hardware decoding.

On the same M5, VideoToolbox and software decoding of a rotated 320×240
AV1 Main MP4 produced identical RGBA pictures and audio. The comparison
covered 30 pictures from the start and 17 after a 520 ms seek. A separate
FFmpeg check confirmed VideoToolbox frames before download and byte-exact
YUV output against libdav1d. The test used 8-bit limited-range BT.709;
it establishes neither HDR support nor sustained decoding capacity.

Set `FM_REQUIRE_PRORES_VIDEOTOOLBOX=1` and run the native `pkgs/live_source`
test filtered to `hardware decode: VideoToolbox ProRes`. On the M5, both
Auto and explicit VideoToolbox decoded ProRes Proxy, LT, Standard and HQ
without fallback. For each profile the test checks 20 pictures from the
start and 15 after a 200 ms seek. PCM audio matched exactly. Against
software the maximum RGBA difference was four codes and the mean was
below 0.002. The fixtures use unscaled 640×360 progressive, limited-range
BT.709 MOV files.

**Need.** A Mac with Metal. The daemon chooses Metal by itself with `--native-media` and prints "Metal unavailable; compositing on the CPU" when there is none. There is no option to choose the CPU. For the comparison use a recording of the same show made on Linux.

**Steps**

1. Start P0 on the Mac. The Metal line must not appear.
2. Play test bars, a still picture, a title with a mask, a scene with ten layers with keys, a fade, and a wipe. Record each for 60 seconds at 1920x1080, 30 and 60 pictures a second.
3. Record the same show on Linux.
4. Compare the two with ffmpeg: `ffmpeg -i mac.mp4 -i linux.mp4 -lavfi psnr -f null -`.
5. Read `$R stats` at the end of each 60 seconds: late and skipped pictures.
6. In Instruments, template Metal System Trace, check that a still picture is not uploaded for every frame (IN-008).
7. Start with `--linear-video` and a 10-bit clip; repeat 2 and 5.

**Pass.** No skipped picture. The still is uploaded once and not for each frame. SW-009 asks that test patterns show no unintended change of range, transfer, alpha or chroma. **The index proposes a number for the difference between Metal and CPU.** Write down the PSNR. **Script.** `perf_show.sh` gives its table on Linux; no script for Metal.

## 1.5 Camera, microphone and screen (AVFoundation, ScreenCaptureKit)

Rows: IN-001, IN-011, IN-012 (Mac as a node), AU-011.

**Already proven.** Stand-in: scripted helpers in the daemon tests (`capture: helper permission, split reads, audio, signal loss, retry and shutdown follow the granted IDs`). Linux screens with real servers: `x11_capture.sh`, `pipewire_portal.sh` with a scripted portal, `portal_gnome.sh` and `portal_wlroots.sh` with real desktops, both passed on 24 December. On the M5 a native ScreenCaptureKit probe followed a single window owned by its own process, with sound and cursor off. The Mac camera, other applications, desktop and audio checks remain open.

**Single-window check.** On an active macOS 14.4 or newer desktop, run `freemix-screen-probe own-window`. This shows a small test card. Require Green and Blue at 192×96 on one generation, a fitted square at 96×96 on a newer generation and a 48×24 crop from a fresh stream. Closing the card must yield no further image or restart, then `TargetGone { returns: false }` for at least another 550 ms. Hidden is insufficient. The check must not request desktop permission. To test directly from `blood/`, run the following in a private store and require all five state lines.

```sh
FM_TEST_OWN_WINDOW=1 blood test --db "$DB/store" --engine native --timeout 38 --show-output apps/freemix-screen-probe -k 'own window: live card'
```

**Need.** A USB camera, its microphone, a second window with moving content. A fresh account for the first question.

**Steps**

1. `freemix-capture-node cameras --helper "$PWD/dist/freemix-camera-helper"`. Without the permission it must say so and show no dialog.
2. Add `--request-permission`. The system asks once. Allow it. Repeat step 1: the camera is listed.
3. The same for `freemix-capture-node audio-inputs`.
4. `freemix-capture-node camera-smoke --source-index 0 --frames 300 --helper "$PWD/dist/freemix-camera-helper"`.
5. Put the camera in a show. The device key is the one from step 2:

   ```sh
   freemix-cli input-add show.freemix 3 "Camera" device:KEY
   freemixd serve show.freemix --native-media --allow-capture 3 \
     --camera-helper "$PWD/dist/freemix-camera-helper" \
     --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 --record-program "$PWD/cam.mp4"
   ```

6. Clap in front of the camera ten times over 30 minutes while recording. In the recording, measure the time between the picture and the sound of each clap.
7. Pull the camera out for ten seconds, put it back. Repeat five times, also into another port.
8. Take the permission away in System Settings while the show runs. Then allow it again.
9. Screens: `freemix-capture-node relay-sources --screen-helper "$PWD/dist/freemix-screen-helper" --request-permission`. Then admit one: `$R source admit desk screen 1 30 cursor audio` and `$R source admit win window "TITLE" 30`.
10. Resize the window, move it to the other display, close it, open it again. Turn the cursor off. Lock the screen and unlock it.
11. Play a known tone in another program with `audio` on. It must reach Program once, without an echo.
12. The Mac as a capture node: see 7.2, with `--camera`, `--microphone`, `--screen` or `--window`.

**Pass.** IN-001: enumerate, hot-plug, choose the format, get picture and sound, notice the loss, recover without changing the input's ID. Sound and picture stay within 20 ms (Profile A in `docs/spec/testing-and-performance.md`). IN-011: list, crop, cursor on and off, survive a change of size and the end of the target. No dialog appears without `--request-permission`. **Script.** None on a Mac.

## 1.6 Core Audio, CoreMIDI, Mac microphone and talk key

Rows: AU-001, AU-008, AU-011, RC-005, IN-005 (Mac part).

Do sittings 4 and 5 on the Mac as well. What differs:

- Headphones: `--headphone-output coreaudio:UID --headphone-player /ABSOLUTE/PATH/ffmpeg`. Not a link: Homebrew's `ffmpeg` is one, so give the real file.
- Output patch: `--patch-output coreaudio:UID --patch-player /ABSOLUTE/PATH/ffmpeg`.
- No command of ours that prints the `UID` of an output device was found. The text in Audio MIDI Setup is not proven to be the same. Write down how you got it.
- MIDI goes through CoreMIDI. Names come from Audio MIDI Setup.
- Talk key: start with `--talk-desk`, open Guests or Intercom in Studio, take the desk, hold the talk key, speak. macOS asks for the microphone once, for Studio. Started from a terminal it asks for the terminal instead. Test it with the signed app.

**Pass.** As in sittings 4 and 5. In addition: the talk key opens only while held; nothing of it is on Program or in the recording. **Script.** None on a Mac.

**Missing driver.** FreeMix has **no signed virtual camera and no virtual audio driver for macOS** (OR-010, AU-011). There is nothing to test. The option `--virtual-camera` needs a separate component that is not delivered. These parts of the rows stay open: engineering work.

## 1.7 The WebKit helper

Row: IN-013.

**Already proven.** With Chromium on Linux: `browser_input.sh`, a click on Program in a median of 169 to 182 ms, a killed page back in 1.4 s. On 27 December the Mac WebKit engine drew a 128×64 in-memory page with transparent margins. A click changed red to green. A CSS change and 150% zoom produced a larger blue rectangle with transparent margins. This runs the native view, callbacks, input and snapshots with an empty host list. The daemon, proxy and real page checks below remain open. `capture_node_smoke.sh` covers refusal elsewhere.

**Need.** macOS 14 or later, one page of your own with transparency, a video and a text field, and one public page.

**Steps**

1. Make an open colour input and start:

   ```sh
   freemix-cli input-add show.freemix 5 "Page" solid:00000000
   freemixd serve show.freemix --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
     --browser-helper "$PWD/dist/freemix-capture-node" \
     --allow-browser 5=https://YOUR-PAGE --browser-options 5=connections,interactive
   ```

2. Without `connections` the helper must be refused with a reason.
3. `$R browser`, `$R browser 5 click 100 100`, `echo hello | $R browser 5 type`, `$R browser 5 zoom 150`, `$R browser 5 reload`.
4. Follow a link to another host. It must be refused unless `--browser-allow-host` names it.
5. Kill the WebKit process in Activity Monitor. Measure the time until the page is back.
6. Open a public page for one hour.
7. Watch DNS on the Mac, for example with `sudo tcpdump -n port 53`, while the page tries to load from a host that was never granted. Slot `f-apps` reports a fault in `1b3e4365`: the helper looked up names that were never granted. The fix must be in the build.

**Pass.** Transparent parts are transparent on Program; clicks and typing arrive; no ungranted name is looked up; the page comes back by itself. The helper plays no sound and reaches no private network: that is stated, not a fault. **Offline check.** From `blood/`, run `blood test --db "$DB/store" --engine native --show-output apps/freemix-capture-node -k 'webkit card:'` on the Mac. Require the line `WebKit card ok`.

## 1.8 Recording, VideoToolbox, notifications and support

Rows: OR-001, OR-002, RC-015.

**Two independent editing recorders.** The [example](README.md#recording-for-editing)
uses FFV1 and DNxHR HQ. Repeat with MPEG-2 4:2:2 in each slot. Verify
the pair on separate volumes and again on a
shared volume. Set different overlays, audio maps and sizes. Check reported
free time before and after starting the second slot. Rotate the files with
continuous counter pictures and a click at each second. Stop and restart
one slot between two pictures. The other slot must stay continuous. Compare
the per-file counts to the decoded files. Match each counted gap to its
slot and take in Studio. Check the four-hour and power-loss trials in
sitting 12. Require limited BT.709, 4:2:2, PCM24 and the requested
profile in both players.

On M5 the three profiles passed rotation at 320×180 and 30 fps. Each
file started with a keyframe at timestamp zero and a click at sample
4,800. MPEG-2 also passed at 30000/1001 with 48,048 and 9,609 samples
per channel in the first and second files. A separate FFV1 and DNxHR HQ
experiment cut 18-frame files before and during the last cluster. The
first 17 pictures retained their pixels and timestamps. Actual power
loss and sustained storage pressure remain open.

**Hardware and operator checks**

1. Start with `--videotoolbox`, record ten minutes, play the file, run `ffprobe` on it. Watch the CPU load against a run without it.
2. Start five streams and two recorders with it. Write down at which number an encoder is refused and what the daemon says.
3. Open the packaged Studio app on a Mac. Launch and reconnect must never prompt for notifications. On page 34 choose **Enable Mac notifications**. Check refusal and cancellation first. After a grant, start a new alert, then repeat with page 34 closed and Studio still running. Confirm that the OS shows the right language and severity. Reconnecting, acknowledging, resolving or silencing a firing must not replay it. During a burst check for at most one new notice every three seconds. Disable notices and check the next firing still appears in Studio.
4. Raise an alert with `$R alerts test`; read it on page 34; acknowledge it; restart; the changed rule is still there if `--alerts FILE` was given.
5. Help, Save Support Bundle. Search the file for your tokens and passwords. None may be found.

**Pass.** Compare each available counter with the operating system over
the same time interval. On Linux `gpu.busy` reports the busiest DRM card
exposing `gpu_busy_percent`. Check the hardware job count with two encoders,
during segment overlap and while stopping. Jobs still waiting on a disk
after their encoder exited must leave the count. A missing sensor and an
unknown device-wide session limit must stay unavailable. macOS hardware
readings still need independent evidence.

**Script.** `stats_daemon.sh` covers the Linux rules, webhook and bundle.
Its GPU and hardware job expectations need a run with the current daemon.

## 1.9 Signing, notarising, installing

Rows: none asks for it by itself. OR-010 and AU-011 need signed components. `docs/spec/testing-and-performance.md`, section 9, asks for checks of installer, update, rollback and signing.

**Already proven.** On Linux `package_linux.sh`, `install_smoke.sh` (Debian 13) and `systems_smoke.sh` (Debian 12, Ubuntu 24.04, Fedora 43, Arch) install, upgrade and remove the packages and run the smoke scripts from the installed files, in containers on Linux 6.18. `oldest_kernel.sh` starts every program on Linux 5.4 with glibc 2.34 and a Haswell processor, emulated. Real computers, cameras and graphics cards were not part of those tests.

On an M5 Mac, `package.py app` populated a fixture with the real AV worker and stand-ins for the other programs. The worker at its packaged path encoded 90 pictures; software decoding recovered all 90 markers in order. The complete Studio bundle, signing, notarisation and installation remain unverified.

**Steps**

1. Assemble:

   ```sh
   dist/freemix-verify studio-bundle --from dist --identifier org.example.studio \
     --version 1.0.0 --build 1 --output dist/studio-1.0.0
   ```

   Add `--dry-run` first. Keep the identifier for ever: macOS ties the microphone permission to it.
2. Build every macOS program listed in `tools/package/programs.tsv`, including `blood build --db "$DB" --release freemix_av_worker.main -o dist/freemix-av-worker`. Add the other files of the app: `python3 tools/package/package.py app dist "dist/studio-1.0.0/FreeMix Studio.app"`.
3. Sign and notarise: set `FREEMIX_SIGN_IDENTITY` and `FREEMIX_NOTARY_PROFILE`, then `sh tools/package/macos/sign.sh "dist/studio-1.0.0/FreeMix Studio.app"`. It gives each program its own rights from `tools/package/macos/entitlements`. The three `codesign` commands that step 1 prints know only two programs and are not enough for the whole app. Notarising by hand is

   ```sh
   cd dist/studio-1.0.0
   ditto -c -k --keepParent "FreeMix Studio.app" upload.zip
   xcrun notarytool submit upload.zip --keychain-profile PROFILE --wait
   xcrun stapler staple "FreeMix Studio.app"
   ```

4. Check: `codesign --verify --deep --strict --verbose=2 "FreeMix Studio.app"` and `spctl --assess --type execute --verbose "FreeMix Studio.app"`.
5. Download the app on another Mac with the browser, so that it is quarantined. Start it by double click with the network off.
6. `open -n "FreeMix Studio.app" --args --project "/path/to/show.freemix" --guests`. The microphone question names FreeMix Studio.
7. Install a higher `--build` over it. The permissions stay.
8. LaunchAgent: `com.freemix.daemon.plist` starts `Contents/Resources/start` from `/Applications`. Load it with `launchctl bootstrap gui/$(id -u) PLIST`, kill the daemon, and see that it returns after about ten seconds.

**Pass.** `spctl` says accepted, source Notarized Developer ID. No warning at the first start. **Script.** `sign.sh`, never run on a Mac.

## 1.10 HUI against another implementation

Row: RC-005. Run `sh tools/e2e/hui_reference.sh` in `blood/`. It needs a Mac, Swift 6 and the network. It builds swift-midi-controlsurfaces and compares both transcripts of `surface_hui_tests.blood`.

**Pass.** It prints `PASS what the surface sends` and `PASS what the surface shows`. On 27 December 2026 (UTC), both checks passed on the M5 with macOS 27.3 arm64 and Swift 6.4, using the pinned reference packages and the transcripts at `b8d67bc14`. The reference produced all 13 actions and read the expected feedback, including faders, meters, display and transport. A physical HUI desk remains to be tested in sitting 4.

---

# Sitting 2. Real phones and Safari

**Bring.** An iPhone and an iPad with Apple Pencil, two Android phones of different makers, an Android tablet with a pen, a Mac with Safari, earphones for each phone, a Wi-Fi access point. More phones up to eight for 2.4.

**Install.** Nothing on the phones. On the server: P1, `freemix-cli`, a camera filming at 240 pictures a second for measuring light.

**Time-independent preparation**

1. Start P1 with these additions. Inputs 5 to 8 are open colour inputs, input 9 a transparent one:

   ```sh
   --guest-voice 5,6,7,8 --guest-rtc 192.0.2.10:8445 --telestrator 9 --live-lan-listen 0.0.0.0:8446
   ```

2. Trust the certificate authority on each device as `WEB_HTTPS.md` says. On an iPhone two steps are needed: install the profile, then turn on full trust.
3. Pair each device by QR code with the role that the test needs.
4. Load Program with a clock that shows hundredths of a second.

## 2.1 Tally and web monitor

Row: RC-014.

**Already proven.** Real programs: Chromium, Firefox and WebKitGTK against the real daemon (`web_daemon_http.sh`, `web_daemon_https.sh`, `web_firefox.sh`, `web_webkit.sh`), under a modelled phone network (`web_conditions.sh`). In headless Chromium a cut reached the light in about 12 ms over loopback. WebKitGTK is not Safari.

**Steps**

1. Open `https://mixer.local:8443/tally`, then `/tally/1`. No certificate warning.
2. Film phone and Program monitor together at 240 pictures a second. Cut 20 times. Count the pictures between the two changes.
3. Leave the page for 30 minutes without a touch. The screen must stay on (wake lock).
4. Lock the phone for one minute, unlock. The page must not show the old state as live.
5. Turn Wi-Fi off for ten seconds; walk out of range and back; switch to mobile data and back.
6. Full screen; turn the phone; largest text size of the system.
7. Revoke the phone on page Devices.

**Pass.** Unknown is shown as unknown, never as safe. It reconnects by itself. A revoked phone loses the page within a second. The row gives no limit for the delay, the index proposes one; write down the median and the worst. **Script.** The logic is covered by the scripts above; none runs on a phone.

## 2.2 Control room and other pages

Rows: RC-007, GX-006, RC-018, IN-014.

**Already proven.** `web_room.sh`, `web_room_camera.sh` and `web_room_load.sh` pass, `web_room_show.sh` passes three times in a row in each of Chromium, Firefox and WebKitGTK, with an optimised daemon. `web_access.sh` (axe-core) and `web_guidance_daemon.sh` exist. A viewer costs 517 to 547 kbit/s and sees pictures 50 to 76 ms old, over loopback.

**Steps.** On each phone and tablet, upright and across:

1. `/room`: cut, fade, overlay, start and stop a recorder, faders, playlist, GO, a camera preset. Ask one person to run a ten-minute show with it.
2. `/operator`, `/replay`, `/titles`, `/presenter`, `/mixer`, `/mixer/buses`, `/inputs`, `/status`, `/whoami`.
3. `/titles`: type with the phone's keyboard, with autocorrect and an emoji; see the draft; take it; edit the same title on two devices at once. One must be told about the conflict.
4. Sign in with the role viewer. Nothing can be changed.
5. VoiceOver on the iPhone, TalkBack on Android: every control has a name and a state.
6. Press a fader and drag with a thumb. The page must not scroll or zoom.

**Pass.** Every control can be hit and read; no page scrolls sideways; what stops or deletes asks first; the recording shows each action once. **Script.** As above; for a real phone none.

## 2.3 Drawing

Row: GX-007.

**Already proven.** `telestrator_chromium.sh` through a probe: an echo of a stroke within about 30 ms at worst. `telestrator_daemon.sh` with the real daemon: ink arrives over the open stream without polling; passed three runs. Pens, fingers and pressure were made by the browser.

**Steps**

1. Open `/draw` on the iPad and on the Android tablet, role graphics.
2. Draw at the same time with pen and finger: pen, line, arrow, shapes, text, stamp, laser pointer.
3. Rest the palm on the glass while you draw. It must leave no mark.
4. Press lightly and hard. Tilt the pen.
5. Undo and clear on one tablet. The other tablet's ink stays unless cleared for all.
6. Try the ten shortcut buttons.
7. Film pen and Program at 240 pictures a second; measure the delay.
8. Turn Wi-Fi off in the middle of a stroke.

**Pass.** No palm marks, no lost or doubled strokes, both tablets show the same. The index proposes a limit for the delay; write down the median and the worst. **Script.** None for tablets.

## 2.4 Guests on phones and in Safari

Rows: RC-001, RC-002, RC-003, IN-029.

**Browser H.264 agreement.** Run `rtc_agreement.sh` as root inside the
Linux test container with `FM_BIN` pointing to the directory containing `freemix-rtc-probe`.
It creates isolated network and PID namespaces and runs sandboxed Chromium
and the probe as an unprivileged user. The test checks both primary codecs,
the MID and payload type, and invalidation on close. `matches_worker=false`
means the requested Program size, rate or bitrate differs from the hardware
worker's fixed output. This test neither starts that worker nor measures video
delivery.

The first browser watch normally requests 640×360. Simulated bandwidth
feedback on a 1280×720 canvas reaches the 2.5 Mbit/s video step with a
clean 3.12 Mbit/s line. A 2.5 Mbit/s line stays on a lower bitrate. These
tests exercise the rate controller separately from the connected browser.

For a separate trial with real receiver feedback, run
`sh tools/e2e/rtc_agreement.sh --climb` in the same container with FFmpeg
and libx264 available. The probe generates moving blocks and uses the
ordinary software return encoder. Chromium must report a decoded 720p
picture, and the room must request the 2.5 Mbit/s step for two seconds.
Both 720p steps have the same dimensions: the receiver's height alone
cannot identify its bitrate. This trial does not run VideoToolbox.

**One local receiver with a physical Mac encoder.** The `RTC pair:` test
connects two local peers in memory. Set `FM_RTC_PAIR=software` to exercise
the command encoder and PLI recovery. By default the test connects the peer
and checks that the software queue rejects an old route's keyframe after
revocation. Those test packets are discarded before transmission.
The VideoToolbox trial needs a Mac with the supported libraries,
a protected worker directory and fresh output and test directories:

```sh
set -eu
trial=$(mktemp -d)
mkdir "$trial/bin" "$trial/out"
blood build --release --db "$trial/build" freemix_av_worker.main -o "$trial/bin/freemix-av-worker"
FM_RTC_PAIR=videotoolbox FM_PAIRED_HOME="$trial/bin" FM_PAIRED_OUT="$trial/out" \
  blood test --release --engine native --show-output --db "$trial/test" \
  pkgs/guest_media -k 'RTC pair: connected' >"$trial/out/test.log" 2>&1
python3 tools/av_paired.py "$trial/out/test.log" "$trial/out/received.h264"
```

The peer sends a scripted 3.12 Mbit/s bandwidth report. The sender uses
the room's normal pacing, keeps software running with direct x264 enabled
for the top step, and revokes the device after recovery from a picture
loss indication. The receiver reassembles the delivered H.264. The checker
decodes both the whole stream and its keyframes and compares the numbered
picture strips with the recorded draw times. It reports skipped draws,
repeated software pictures and gaps. For each recovery gap, `omitted_before_*`
counts missing draws due before feedback or revocation and `omitted_since_*`
counts those due at or after the event through the first replacement keyframe.
Both count toward `omitted_draws`. Scheduled time alone cannot establish
whether a particular picture reached the encoder. `feedback_to_key_ms` measures
the time from the request to receipt of the recovery keyframe. After a
forced hardware keyframe takes over from software, the switch may request
one recovery keyframe as early as 250 ms after the startup force. It spends
this allowance at admission, even if the worker reports Full. The switch
waits 500 ms before issuing another force. The worker can retry the same
request sooner after Full. The incoming feedback limit and the software
encoder's 500 ms interval are unchanged.
The encoder can need another input to release a packet. If all four hardware
credits stay occupied for 150 ms without a reply, the RTC loop revokes the
route and requests a fresh software keyframe. It consumes available replies
first. A Full reply releases a credit but does not reset the separate
one-second limit since the last accepted hardware picture. A pause with
fewer than four outstanding draws does not trigger the shorter limit.
In this trial only a keyframe at a
software bitrate change may repeat a draw. It requires one unambiguous record
per received picture. This measures a simple scene and an in-memory peer;
it does not certify browser delivery, link capacity or live SIP coexistence.

RTC cameras share a budget of 96 pictures/s. Each RTC input is capped at
the show rate or 30 pictures/s, whichever is lower. The scheduler reserves
up to 12 pictures/s per HTTPS camera. Reconnect after increasing the show
rate to update the decoder filter. The separate 120 pictures/s experiment
had excessive CPU contention in all eight runs. Throughput under load
remains unverified.

**Direct FFmpeg returns.** On Linux x86-64 with FFmpeg 7.1.6, one Chromium
guest received the same test show with each encoder backend. `rtc_voice.sh`
checked the 1 kHz tone, silence and recovery at a 20 ms packet interval.
`rtc_vp8.sh` checked the negotiated codec and read twelve advancing picture
numbers from a 640×360 Program feed. For each codec the daemon started an
encoder process in forced process mode and none in direct mode. The
incoming decoder process was visible in both cases. These checks establish
playback and backend selection for one guest.

On 26 December a Linux release build using both direct encoders failed
`rtc_return.sh` in round one. Eight guests received 25.5–25.7 pictures/s
at 1080p, below the 28.5 minimum. The clip slipped three frames and one
show frame was late. In four diagnostic eight-guest runs, one per combination
of audio and video backends, every combination had late frames. Direct VP8
reported 117 and 147 drops against 50 and 56 with the process encoder.
These short runs do not establish a cause. Direct VP8 remains opt-in.

**After correcting the encoder clock.** The 1080p test with a missing draw
every ten pictures measured 4.03 Mbit per 30 pictures on Linux (previously
7.17) and 4.02 on the M5. Playback still uses the original draw timestamps.
In a release run the first Chromium guest received 29.95 pictures/s at
4.00 Mbit/s alone and 29.95 at 4.01 Mbit/s with four guests. Guest seven
timed out while connecting, so this run gives no eight-guest result. A
separate single-guest check also timed out during connection. In two
diagnostic rounds at 640×360, all sixteen Connect clicks reached the
button and all guests connected. The intermittent failure remains open.

**Direct software H.264.** Use a fresh absolute capture path. The guest
test disables child processes, drives the encoder synchronously and
reassembles RTP locally. Decode each group independently to check that
forced keyframes carry their own parameter sets. These checks do not
measure scheduling, receiver feedback, network delivery or capacity.

```sh
FM_AV_X264=1 FM_X264_CAPTURE="$OUT/joined.h264" blood test --db "$DB" \
  --engine native --release --show-output pkgs/av pkgs/guest_media -k x264
python3 tools/av_x264.py "$OUT/joined.h264"
```

Without `FM_X264_CAPTURE` the guest test checks the requested Program
size only. On an M5 the three groups of 30 reassembled pictures used
3.12, 2.43 and 2.48 Mbit. The encoder's 2.5 Mbit/s target allows a
startup burst. In a separate trial with authored Program frames and a
simulated browser seat, software, VideoToolbox and software again
delivered 1, 19 and 8 decoded pictures. A simulated keyframe request
caused a 232 ms gap; the switch back to software took 33 ms between
pictures. A second queue received the software return throughout.

**Already proven.** Real Chromium and Firefox, up to eight guests (`rtc_daemon.sh`), behind symmetric routers with coturn, over TCP and with loss (`rtc_nat.sh`). Separation of channels, guest to guest in 280 to 365 ms (`intercom_daemon.sh`). Real SIP phones baresip and linphonec, and kamailio (`sip_daemon.sh`, passed three times). Safari never.

**Known not to be met.** There is no simulcast. The cameras of all guests share 96 pictures a second, at most 30 each, so eight guests get about 12 each. Earlier builds passed three eight-guest 1080p30 loopback runs at 4 Mbit/s. Capacity on the current build remains unverified.

**Steps**

1. `$R guest open`, then `$R guest invite name:"Phone A"`. Send the link.
2. Open it in Safari on the iPhone, in Safari on the Mac, in Chrome on Android. Allow camera and microphone. Then refuse them once and look at what the page says.
3. `$R guests`, `$R guest admit ID GRANT`, `$R talk bind 1 5 --guest ID`.
4. Switch between front and back camera and between microphones. Put earphones in and out. Turn the phone.
5. *Return.* Speak on Phone A. It must hear everybody but itself.
6. *Echo.* Without earphones, at normal volume, in a quiet room. Record Program and the other guest's return.
7. *Round trip.* Phone A claps next to a recorder; guest B's phone lies next to a loudspeaker of the studio return. Measure the clap and its return on one recording, ten times.
8. Take a phone call, put the browser in the background, lock the phone, change from Wi-Fi to mobile data. After each the page must recover or say what to do.
9. Lobby and chat: private and group messages, `$R guest say all "TEXT"`, remove a guest. The removed one cannot come back with the same link. With a delay of 500 ms on Master, remove a guest who is speaking: they are heard for half a second more. Without a delay they are silent at once.
10. Eight phones at once for 30 minutes. Write down heat, battery and stops.
11. A telephone: `--sip-listen 192.0.2.10:5060 --sip-allow 192.0.2.0/24`, then `$R sip list`, `$R sip answer CALL 5`. Use a desk phone of a known maker. The call is encrypted only with `--sip-tls PORT` and a phone that asks for it; `--sip-encrypted` refuses all others. With `--sip-video` also a video phone: its picture in its seat, Program on its screen, and no torn picture when the phone turns or changes its size.

**Pass.** RC-002: never its own voice, no echo loop, no other guest's private channel. RC-003: the state shown for each device is true. The index proposes a limit for the delay. **Script.** `rtc_daemon.sh`, `rtc_nat.sh`, `sip_daemon.sh`, `sip_video.sh` cover the logic; none a phone.

## 2.5 Viewers: LiveLAN and HLS

Rows: OR-017, OR-007.

**Already proven.** `ladder_daemon.sh`: 1080p, 720p, 480p and sound alone while recording. `restart_daemon.sh`: viewers go on after five kills, three passes. `hls_player.sh` plays both streams with hls.js 1.7.5 in Chromium over three kills: passed on 24 December. Apple's player never.

**Steps**

1. `FREEMIX_LIVE_LAN_PIN=4711 $R live-lan set --on --max-viewers 32 --pin-env --wait --timeout-ms 20000`. Choose your own PIN of 4 to 12 digits.
2. Open the address of `--live-lan-listen` on each phone. Try a wrong PIN, then the right one.
3. Film Program's clock and the phone together. The difference is the delay. Take it after 1, 10 and 60 minutes.
4. Lock and unlock; AirPlay to a television; mobile data must not reach it.
5. Compare the bandwidth that `$R live-lan status` reports with that of the access point.
6. For the ladder: `--renditions ID=1280x720:3000:128,1920x1080:6000:128 --hls-listen 127.0.0.1:8080` with `FREEMIXD_HLS_TOKEN` set. The listener is loopback only. Play it in Safari on the same Mac.
7. On the Mac, run Apple's `mediastreamvalidator` on the playlist. It is not part of FreeMix.
8. In Safari, throttle the network in the developer tools. The picture must go down and up again.

**Pass.** OR-017: the delay is in the class of about ten seconds, the reported bandwidth is right, Program is not affected. OR-007: no error of the validator, and the rendition changes without a stop. Low-latency HLS (`--low-latency-hls ID`) is a single stream and was played by hls.js only; try it in Safari too. There is no DASH. LiveLAN is not encrypted; do not use it on a network you do not trust. **Script.** `hls_player.sh`; none for Safari.

---

# Sitting 3. Capture hardware

**Bring**

- Two USB (UVC) cameras of different makers, at least one with a microphone and one that offers 1080p60. A Magewell-class USB capture stick.
- A Blackmagic DeckLink card with two or more connectors, better four; SDI cables; an SDI monitor.
- A signal source with SDI, embedded sound, timecode and interlaced modes (1080i50 or 1080i59.94). A camera with a green or blue screen.
- A black-burst or tri-level sync generator. A downstream keyer or a vision mixer with key and fill inputs.
- A camera with PTZ over VISCA/IP.
- AJA and Bluefish444 cards only for step 3.3.

**Install.** Linux with a real kernel for UVC; Blackmagic Desktop Video; an FFmpeg built with DeckLink support (`ffmpeg -hide_banner -devices` lists `decklink`). Debian's FFmpeg does not have it.

**Time-independent preparation.** A show with camera inputs 1 to 4 and one graphic with transparency (input 5). Know the show's rate: an output's RATE must be the same.

## 3.1 USB cameras

Rows: IN-001, IN-002, IN-025, IN-026.

**Already proven.** `uvc_kernel.sh`: the adapter with a real Linux kernel's drivers in an emulated machine, `vivid` and `uvcvideo` with a USB camera made of software. `adapter_daemon.sh`: the real daemon with the adapter and pictures from a pipe. Both passed on 24 December. No physical camera.

**10-bit capture (SW-009).** The [P010 option](apps/freemixd/VIDEO.md#capturing-native-10-bit-video)
needs a connector that lists the exact format and mode. No bundled
adapter offers it. With a suitable source, feed a limited-range neutral
ramp plus separate Cb and Cr steps. Compare the source words with the
linear input and a 10-bit ISO. Test the same input on the 8-bit path.
Remove the cable, change the advertised format, then reconnect. An old
picture must clear on loss. A new 8-bit offer must be refused for the
P010 grant. Record bit depth, pitch, retained levels and color error.

**Steps**

1. `freemix-adapter-uvc list`. The adapter gives pictures without sound: every picture leaves it with an empty sound block. Admit the camera's microphone by itself with `$R source admit mic sound KEY`.
2. Start, with the names from step 1. The adapter path must be absolute:

   ```sh
   freemixd serve show.freemix --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
     --allow-capture 1 --device-adapter uvc=/ABSOLUTE/freemix-adapter-uvc \
     --device-input 1=uvc/DEVICE/CONNECTOR,1920x1080@30:bgra --record-program "$PWD/uvc.mp4"
   ```

3. Run two hours with a clap every ten minutes. Measure the time between picture and sound of each.
4. Pull each camera ten times. Put it into another port. Swap two equal cameras.
5. Give input 1 an alias and change only the alias (IN-025).
6. Repeat with 720p60, 1080p60 and UHD if the camera has them.

**Pass.** The input ID never changes. No camera takes the place of another. Sound and picture within 20 ms over two hours. A mode that the camera lacks is refused by name. **Script.** The two above, without hardware.

## 3.2 DeckLink in and out

Rows: IN-002, OR-008, SW-012, GX-009.

**Already proven.** Stand-in only: `adapter_daemon.sh` puts `decklink_standin.py` in the place of an FFmpeg with DeckLink support. Four outputs, sound, key and fill run in the daemon tests against simulated connectors.

**Limits in the code.** Pictures go to the card as UYVY, 8 bits. The card's internal keyer is not used: a key needs a second connector, written `key:DEVICE`. The genlock state is always `Unknown`. So "genlock status" of IN-002 and "reference/genlock" of OR-008 cannot pass by software; step 6 judges only the wire.

**Steps**

1. `freemix-adapter-decklink --ffmpeg /ABSOLUTE/ffmpeg list`.
2. Give the daemon `--device-adapter dl=/ABSOLUTE/freemix-adapter-decklink --device-ffmpeg dl=/ABSOLUTE/ffmpeg`. The FFmpeg must be a regular executable file, without symlinks, set-ID bits or group or world write access. It applies only to `dl`. Without an override the adapter has a fixed `PATH=/usr/bin:/bin`. Confirm both sides of a key and fill pair support the selected mode and reserve both connector names before launch.
3. Input: `--device-adapter dl=/ABSOLUTE/freemix-adapter-decklink --allow-capture 2 --device-input 2=dl/DEVICE/CONNECTOR,1920x1080@30:nv12:audio=2`. Use `:timecode` only on an adapter that exposes camera labels. The current raw FFmpeg DeckLink route cannot recover them from the picture.
4. Outputs, four at once:

   ```sh
   --device-output 1=dl/DEVICE1/out,1920x1080@30:nv12:audio=2,program \
   --device-output 2=dl/DEVICE2/key:DEVICE3,1920x1080@30:bgra:alpha=straight,graphic:5 \
   --device-output 3=dl/DEVICE4/out,1920x1080@30:rgba:audio=2,output:2
   ```

5. Send a moving counter with a beep each second. Record all connectors on one external recorder. Compare picture, sound and offset between connectors over one hour.
6. Feed the reference signal. For an adapter reporting external lock add `:ref=external`. Compare the output with the reference on a waveform monitor. Remove the reference for a minute. `reference_unlocked` requires an actual unlocked reading. If status stops while pictures continue, expect `reference_unknown` after three seconds. An adapter with no external reference capability must decline the request before playout.
7. Key and fill: connect outputs 2 to the downstream keyer. Fade a soft-edged graphic in and out, then move it fast. Look for one frame between key and fill, dark or bright edges. Repeat with `alpha=premultiplied` and the keyer set to match.
8. Interlaced source: a horizontal pan with and without deinterlacing. Look at the field order.
9. Pull each SDI cable; restart the source; kill the adapter process.
10. Run SW-012 separately on four independent connectors. From `blood/`, with four recorder channels on the same clock, start the following playout. On `READY` record at least one hour of 1080p30 with stereo 48 kHz PCM. Preserve timestamps and unity gain. Pass the files to the judge in connector order.

    ```sh
    sh tools/e2e/output_routes.sh --hour --decklink-ffmpeg /absolute/ffmpeg CARD1 CARD2 CARD3 CARD4
    python3 tools/e2e/output_routes.py --hour A.mov B.mov C.mov D.mov
    ```

    Check Program with its overlay, clean Preview, a four-cell wall and a wall containing that wall. Every tile's counter must agree on every picture, including clean feeds. A repeated or missing number fails even if overload protection reduced Preview or MultiView refresh. Check the pulse timing and the independent audio routes in the same recordings. Keep the report with all four files. Both commands accept `--quick` in place of `--hour` for a short rehearsal.

**Pass.** Each connector shows its own source with its own sound. Key and fill are never apart by a frame. A lost cable costs only its own connector. Unsupported features are refused by name. **Script.** `adapter_daemon.sh` and `output_routes.sh` without arguments use stand-ins. Only step 10 exercises the recording judge against physical outputs.

## 3.3 AJA and Bluefish444

Rows: IN-002, OR-008.

`freemix-adapter-aja` and `freemix-adapter-bluefish` exist only to refuse: "this build has no AJA NTV2 SDK", "this build has no Bluefish444 SDK". They are not in the package. **A card changes nothing.** Engineering work and a vendor SDK are needed first. The only check today: starting with such an adapter gives that reason and the show goes on (`adapter_daemon.sh` contains this case).

## 3.4 Cameras in the picture: keys, sets, delay, effects

Rows: SW-007, SW-008, IN-020, IN-021, IN-022.

**Already proven.** The mathematics in tests and at 1080p on the CPU. Camera pictures never. `perf_show.sh` has the scenes `layers`, `virtualset`, `effects` and `delay`; on 8 of 32 virtual cores the first three were too slow to measure at 1080p, the delay passed at 1080p30 (p99 17.6 of 33.3 ms) and failed at 1080p60.

**Steps**

1. Film a person with loose hair, a glass and fast hands before green, then blue. Key it on page 8. Judge edges, spill, shadows. The green or blue estimate and the polygon matte have no operator control yet: write that down, do not judge it.
2. Virtual set with three cameras for 30 minutes. `$R vset cameras`, `$R vset camera SCENE ID`.
3. A scene with one background and ten layers from two cameras, each cropped and keyed. Read `$R stats`.
4. Delay: `--live-delay 1=1800+300 --live-delay-mib 8192 --live-delay-clips "$PWD/clip.mp4"`, then `$R live-delay 1 seek 900`, `$R live-delay 1 loop 300 150`, `$R live-delay 1 save 300 150`, `$R live-delay 1 live`. Compare lip and sound at every step.
5. The interlaced source through every step of the effect stack.

**Pass.** Sound and picture stay together. No skipped picture on the machine that is to be certified. Judgement of keys in words and pictures. **Script.** `perf_show.sh` for speed with files.

### Direct VideoToolbox guest encoder diagnostic (macOS arm64)

Run from `blood/` with the supported Homebrew FFmpeg 9.1 libraries,
`ffmpeg` and `ffprobe`. Set `DB` to a private build directory and `OUT`
to a new directory on a local disk.

```sh
blood build --db "$DB" freemix_av_probe.main -o "$DB/freemix-av-probe"
python3 tools/av_probe.py "$DB/freemix-av-probe" "$OUT"
```

The supervisor allows one 15-second capture. Require 90 ordered 720p30
pictures, forced IDRs at 0, 30 and 60, complete RTP reassembly and an
independent software decode. The encoder requires hardware. The synthetic
input uses limited-range BT.709 and a 2.5 Mb/s target. The loopback checks
the agreed Constrained Baseline level 3.1 profile and packetization mode 1.
It does not exchange SDP with a browser or measure network latency.
The daemon always keeps this in-process diagnostic separate from guest delivery.

To test the encoder in a separate process, use a fresh directory for
`WORKER_OUT`. The [pipe protocol](apps/freemix-av-worker/README.md)
accepts only trusted, tightly packed local pictures.

```sh
blood build --db "$DB" freemix_av_worker.main -o "$DB/freemix-av-worker"
python3 tools/av_worker.py "$DB/freemix-av-worker" "$WORKER_OUT"
```

On the M5, the worker refused an extra argument, premature EOF, a short
header, a short picture and an invalid length. The capture then decoded
all 90 pictures in order with the three requested IDRs. At most two draws
were outstanding. The median time from starting a write to receiving the
packet was 36.0 ms and the 95th percentile was 45.2 ms. This checks the
local pipes and codec. Live guest delivery and saturation remain open.

For the managed Program test, put the probe and worker beside each other
in a protected directory. Use a new `MANAGED_OUT` for each test.

```sh
python3 tools/av_managed.py "$DB/freemix-av-probe" "$MANAGED_OUT"
python3 tools/av_supervision.py "$DB/freemix-av-probe"
```

The first command renders four ordinal patterns on Program and converts
opaque full-range Rec.709 to limited-range left-sited I420. The worker uses
VideoToolbox through libavcodec. On the M5, an unpaced burst filled the
queue on draw four. Pacing the prepared frames at 30 fps yielded four
decoded ordinals, IDRs 0 and 2 and 17 RTP packets (largest 1,192 bytes).
Independent software decode found mean absolute errors below two codes
per plane per picture. This short offline test gives no sustained rate.

The second command copies the probe into disposable directories with
stand-in workers that ignore termination requests. It checks refusal of a
bad header and deadlines for missing Ready, blocked input and stalled Drain, verifies
that the child is gone and requires no encoded files to be published.

The incremental parent reserves four draws in all, including queued input,
partial writes, pending replies, accepted frames and unread results. A
dedicated owner must step the worker even while idle and during shutdown
to enforce the five-second deadlines. Cancellation invalidates outstanding
results before the child is reaped.

### Experimental single-browser return

The default remains software. For an off-air trial on macOS, install the
matching `freemix-av-worker` beside the daemon in a protected directory.
Set `FM_GUEST_H264_WORKER=videotoolbox` before starting the daemon with
WebRTC and `--linear-video` enabled. Use a managed, opaque Rec.709 Program at 1280×720 and
exactly 30 fps. The browser must negotiate Constrained Baseline level 3.1,
packetization mode 1 and level asymmetry, and reach the 2.5 Mb/s step.
The 360p/500 kbps starting step stays on software. The separate software
encoder remains running for fallback and for viewers sharing the same
return, including phones. A hardware keyframe has 120 ms to replace the
software picture after admission. Worker startup has its own deadline.

For direct Apple VideoToolbox completion, also set `FM_GUEST_VT_NATIVE=1`.
This switch alone leaves software selected. The worker tries FFmpeg's
VideoToolbox encoder if native setup fails before Ready. Once Ready has
been sent, a worker failure requires a new generation and software recovery.
The native encoder requests 1.5 Mb/s and a 187,500-byte one-second limit
for the first 30 pictures to reduce startup overshoot. It then raises both
settings to 2.5 Mb/s and 312,500 bytes within the same session. These are
encoder requests; verify the actual stream including parameter sets.

Run `python3 tools/av_worker.py "$DB/freemix-av-worker" "$NATIVE_OUT" --native`
on a Mac with a fresh output directory. After the 90-frame test this checks
900 numbered pictures, waiting for each packet before sending another input.
It verifies sparse draw timestamps, the separate codec clock, forced IDRs,
independent decoding and clean drain. The longer run forces an early IDR
at picture 8. Both captures must stay within 2.5 Mb/s in every rolling
30-picture window of Annex B video, excluding transport headers.
For a connected trial, add `FM_GUEST_VT_NATIVE=1` to the
`FM_RTC_PAIR=videotoolbox` command above.

For an offline handover check, use the managed capture above, a new
output directory and a fresh compiler store:

```sh
python3 tools/av_handover.py "$MANAGED_OUT" "$OUT-handover" "$DB-handover"
```

The offline check decodes software and captured hardware frames across
loss, recovery and fallback. A separate concurrent M5 trial with a
simulated seat decoded 90 ordered hardware pictures with two outstanding
at peak. Startup took 108 ms, followed by 33 ms to the first delivered
keyframe. A release-mode trial rendered 17 distinct Program pictures in
9–11 ms each and independently decoded the first 16 in order before
shutdown. The debug build took 213–218 ms per draw and missed handover.
Live promotion still requires observation of a connected browser
at the exact step, feedback, recovery and software fallback, with the
phone return checked independently. No live capacity verdict yet.

## 3.5 PTZ

Row: IN-028.

**Already proven.** Stand-in: a model of a VISCA camera on UDP (`web_room_camera.sh`, `vmix_desks.sh`). The Studio PTZ window has separate in-memory session tests. AppKit event delivery and physical camera timing still need measurement.

**USB control on Linux.** Grant capture and PTZ separately. For example,
`--native-media --allow-capture 1 --ptz-uvc 1=/dev/video2` requires
input 1 to match the UVC bus and camera identity (`v4l2:BUS#CARD` or
bridge `BUS/0`). Use the actual node for the rig. The daemon accepts
the control flags that the kernel's uvcvideo driver sets in the versions
read; no real camera was tried. If yours is refused, write down the
reason that it gives. Do not move the camera by its remote or its own
tracking: a camera that only repeats its last order swings back at the
next small move. Confirm that another
node, a different bus and a missing capture grant are refused. Check
reported absolute ranges, steps and readback for each supported axis.
Measure travel after Stop even if the application reports completion.
With the camera safely off air, remove the device during a bounded move.
A replacement on that node must receive no queued motion. Restart the
grant deliberately after checking its identity. Check unsupported axes
and hardware preset requests for refusal. Use the network rig below
for numbered presets.

**Steps**

1. On an isolated test rig, use an off-air input and a clear travel area. Start the native daemon with an explicit grant such as `--ptz 1=192.0.2.50:52381,presets=8` (substitute the rig address) and local control. Have a separate way to stop the camera if the network fails.
2. `$R ptz status`, `$R ptz nudge 1 20 0`, `$R ptz stop 1`, `$R ptz recall 1 3`, `$R ptz focus 1 manual`.
3. On macOS, open `freemix-studio --control 127.0.0.1:PORT --ptz-window` with the operator token. Wait for the first server heartbeat. Check all eight mouse directions at different speeds and the four arrow keys. A held press requests one nudge of at most 300 ms. Release early, switch applications, and close the window during separate moves. Check that each sends Stop. Try manual and auto focus, Camera home, a granted preset, and Remember here followed by Return to mark after moving. A viewer can read status only. Check preset recall separately on `/room`.
4. Press Stop camera during recall and test Esc separately. Measure from the stop request to physical rest, including when the motion receipt is delayed. Delay a nudge past its deadline and check that the daemon refuses it. Check that a lost answer never replays a move.
5. Disconnect the test network during motion and record any continued travel. Restore the link and verify a stop before another drive. Test daemon shutdown during motion separately.
6. With one compatible Mac controller connected, enable it explicitly on a fresh, resting off-air camera. Centre both sticks and hold the left shoulder before moving. Use the left stick for pan and tilt and the right for zoom and manual focus. Check that holding through a deadline, a missed heartbeat, disconnection, focus loss or reassignment cannot repeat a move. Release and centre before the next drive. Stop and Escape must disarm the controller. Repeat after a camera restart and check that a temporary mark from the old run cannot move it.
7. Preview two virtual inputs whose aliases specify different camera positions. Check one move per selection, deferred while that camera is on air. A position saved on an alias and a temporary window mark are distinct from a numbered preset stored by the camera.

**Pass.** On the connected rig, the camera must rest within 200 ms of the stop request, even during a 300 ms nudge. An accepted request alone does not confirm rest. Check preset accuracy within 0.5 degrees on 10 of 10 recalls. The camera stops when the daemon starts and ends. After an unknown outcome the CLI exits with 3. Record lost-link behavior separately. **Script.** The two above, stand-in.

---

# Sitting 4. Control surfaces

**Bring.** As many as possible of: a Mackie Control or a compatible desk with motor faders, a Behringer X-Touch, a real HUI desk or one with a HUI mode, an Akai APC mini, a Novation Launchpad, a DJ controller with a jog wheel, a Contour ShuttlePRO or ShuttleXpress, a MIDI T-bar, a TSL tally display (3.1 and 5.0), an OSC app on a tablet, a lamp on the network. A MIDI interface with a DIN cable.

**Install.** Linux: read access to `/dev/snd` and, for a Shuttle, to its `/dev/hidraw` node. Mac: nothing.

**Time-independent preparation.** Start P0 with `--control-surface "$PWD/surface.json"`. A missing file is made. Do Linux and Mac: Linux has its own raw MIDI driver, the Mac uses CoreMIDI.

Rows: SW-001, SW-004, OR-014, AU-009, RC-005, RC-006, OR-015 (timecode), GX-003 (counting keys).

**Already proven.**

- `surface_raw_midi.sh`: Linux MIDI ports against a pseudo-terminal, not a kernel port.
- `mtc_kernel.sh`: MIDI timecode through a real ALSA port of an emulated kernel. `mtc_daemon.sh` passes, with a pseudo-terminal.
- Profiles are built from public descriptions. No maker's device was connected.
- A fast fader ride steps by 0.015 dB at most.
- `hui_reference.sh`: see 1.10.
- `surface_kernel.sh` only tells what the kernel offers.

**Steps, for each controller**

1. `$R surface` lists the MIDI names. `$R surface profile NAME ID MIDI-NAME`, for example `mackie-control`, `mackie-extender`, `x-touch`, `apc-mini`, `launchpad`, `dj-jog`, `shuttle`, `hui`. Add `operator` when it must switch.
2. Move every fader, knob, button and wheel. Compare with what the profile says it does. List each wrong one with the bytes; `amidi -d -p PORT` on Linux shows them.
3. Learn one control by hand: `$R surface learn MIDI-NAME 10`, then `$R surface bind ID button CONTROL TARGET`.
4. Turn the levels in Studio. Motor faders follow, do not hum, and do not fight the hand: touch one while Studio moves it.
5. Displays show the names of inputs, also with accents. Lamps follow Program, Preview, recording, streams, mute.
6. Ride a fader fast with a steady 1 kHz tone. Record Program. There must be no steps to hear.
7. T-bar: pull half, back, through, and let go in the middle. Then black: `$R status` and Program agree. During it look at an output that shall stay clean (SW-004).
8. Press Cut on the surface, in Studio and in the CLI during one fade (SW-001).
9. Replay: jog and shuttle on two decks with two controllers at once (OR-014). See 0.7 before you judge motion.
10. Pull the cable; put it back; into another port; start the daemon without the device.
11. Two shows on one desk with one file: write down what happens. The notes say that they share the file.

**Two replay players.** Use separate MIDI inputs, each on channel 1.
Assign `cdj-3000-a` to the first and `cdj-3000-b` to the second. Use
the exact port names and different device IDs. The assignments cover
CDJ-3000 and CDJ-3000X input messages. Compare a click on each selector
with one recorded frame. Check both platters at centre and either end,
Track Search, Play, Cue, Memory, Loop In and Out and Hot Cues A to D
(25, 50, 75 and 100 percent). Unplug one while shuttling, then remove
that assignment during a second shuttle. Verify the other wheel keeps
control of its own deck. Repeat with the first deck playing normally.
Reload the file and check both names and deck assignments. These
profiles do not send lamp or display data to the players.

**Steps for tally and network**

12. Put a TSL display into `surface.json`, in the field `tally`: `protocol`, `send_to` and `displays`. The exact form is in `blood/pkgs/automation/surface_tally.blood`. Test 3.1 and 5.0 by turns.
13. Cut 20 times. Film Program and lamp at 240 pictures a second.
14. OSC: a device with `osc` and `send_to` in the same file, or `--osc-listen 127.0.0.1:PORT` for a program on this computer.
15. `send_to` a multicast address with `"group": true`. It was only type-checked.
16. MIDI timecode: `--timecode-midi NAME`, then `$R clock timecode midi=in zone=Europe/Madrid`. Pull the cable for two seconds, then for ten.

**Pass.** Every control of a profile does what the profile says, and comes back after a reconnect without a jump of a level. The display reads the packets without a fault. The RC-006 lamp target is 100 ms after a change and 2 s to recover. Existing automated checks use stand-ins.

**Linux indicator lamps.** Use the [local example](README.md#local-gpio-tally-on-linux) on a dedicated bank. Confirm the exact chip label and every assigned line. Verify that a wrong label and a busy bank leave every lamp untouched. Film twenty cuts with the display and all six lights in frame. Remove one binding while the rest keep refreshing and time its extinction. Stop the daemon and check all lights go dark. Reconnect the same bank five times, including once after changing the show during the outage. Score the first correct indication after each reconnect. Save kernel, chip and line details with the recording. The Mac tests use a simulated bank. Linux and physical lamp results are still due.

---

# Sitting 5. Real sound devices and headsets

**Bring.** A sound interface with at least 8 inputs and 8 outputs, better 16. A second one with its own clock. A stereo USB interface, closed headphones, two headsets, a microphone, a loudspeaker. A reference level meter or a calibrated file set (EBU). A camera with an intercom connector if one is at hand.

**Install.** Linux with PipeWire and `pacat`; `pactl list short sinks` and `pactl list short sources` name the devices. On a Mac see 1.6.

**Time-independent preparation**

```sh
freemixd serve show.freemix --native-media --listen 127.0.0.1:8870 --control-listen 127.0.0.1:8871 \
  --admissions "$HOME/freemix-admissions.json" \
  --headphone-output pulse:SINK --headphone-player /usr/bin/pacat \
  --patch-output pulse:SINK2 --patch-player /usr/bin/pacat --talk-desk \
  --record-program "$PWD/mix.mkv" --record-track-codec pcm --record-track all=master
```

Admit the interface: `$R source admit mics sound KEY`, then `$R input add`.

## 5.1 Channels, patch, drift

Rows: IN-005, AU-002, AU-003, AU-004, AU-010, IN-023 (sound).

**Already proven.** Real programs with virtual devices: `audio_patch.sh` with PipeWire devices of 8 and 16 channels, passed three times. `bus_rack_daemon.sh` for processing on buses. No real card.

**Steps**

1. Send a tone of another pitch into each input. `$R patch map INPUT CHANNELS ROUTE`. Record. Measure each track with FFmpeg.
2. `$R patch output show`, `$R patch output route program:left 1`, `$R patch output route aux1:left 3`. Listen on each connector; nothing on the others.
3. Unplug the interface for a minute. Nothing may come out of another device. It returns on the same channels.
4. Drift: run four hours with the second interface on its own clock. Record a click every minute that reaches both. Measure the distance of the clicks at the start and at the end. Read `sound.correction_ppm` per source in `$R stats`. Positive means FreeMix consumes source samples faster, negative means slower. Reverse the relative rates and check the sign against an independent measurement. Force a short supply and an oversized burst, then reconnect. Check that the previous correction clears before playback settles. Record capture latency separately and investigate the earlier 3 ms shortfall.
5. Different sources on two secondary mixes, heard on two buses.
6. Loudness: play the EBU reference signals. Compare the recorder's report with the meter.

**Pass.** Channels never mix. No gap, no click. Sound within 20 ms of the picture (Profile A). The loudness limit of the EBU signals; the row itself names no number. **Script.** `audio_patch.sh`, `sound_levels.py`, virtual.

## 5.2 Strip, processing, automix

Rows: AU-001, AU-005, AU-006, AU-007.

**Already proven.** The mathematics in tests. `bus_rack_daemon.sh` hears racks as tones. Program did not change while headphone cues did (`monitor_daemon.sh`).

**Steps**

1. Two people speak into two microphones. Set gain, equaliser, gate and compressor on page 23. Compare the curve of the equaliser with a sweep into a measuring program.
2. Groups: `$R mic group 1 Table`, `$R mic assign 3 1 weight=1 priority=10`, `$R mic on 1`. Talk one at a time, then together. The room noise must not rise.
3. A plugin made with the FreeMix SDK by somebody else, with `--audio-plugins FILE` (mode 0600). Kill it on air: `$R plugins`, `$R plugin restart INPUT SLOT`. VST3 is not loaded; the row does not ask for it.

**Pass.** No jump of level, no click. A killed plugin costs only its own effect. No third-party plugin was found in the notes. **Script.** None for microphones.

## 5.3 Headphones, talkback, headsets

Rows: AU-001, AU-008, RC-002.

**Already proven.** Real programs, virtual devices: `monitor_daemon.sh`, `intercom_daemon.sh` (three guests, 280 to 365 ms), `camera_intercom.sh` over OMT and SRT, `node_return.sh` for a speaker at a capture node on Linux. All reported as passed.

**Steps**

1. `$R monitor source aux1`, `$R monitor cue 3`, `$R monitor tap afl`, `$R monitor dim on`, `$R monitor mute on`. Listen. Record Program all the time.
2. Channels: `$R intercom set 1 name=Cameras feed=master feed-db=-20 page=on`, `$R intercom hear 1 5`, `$R intercom talk 1 5 4`.
3. Two operators with headsets talk through Studio and `/listen` for ten minutes.
4. A capture node with a real speaker: put `"returns":[{"node":"cam","output":2}]` into the relay file; on the node `--speaker pulse:SINK --speaker-player /usr/bin/pacat`.
5. Search the recording for any talkback. Subtract the expected mix if possible.
6. Measure the time from mouth to ear for each path, ten times.
7. A camera with a talkback connector: there is no support for hardware talkback connectors. Do not claim it.

**Pass.** Nothing of any talkback or cue is on Program. Nobody hears themself. For `/listen` the design note expects 140 to 180 ms and names 250 ms as the limit; the others have none. A client that posts its microphone in pieces of 40 or 60 ms waits longer, so that speech does not break up; Studio posts 20 ms and does not. **Script.** As above, virtual.

Longer wait than with pieces of 20 ms, at most, once the queue is at rest, calculated in simulated time and not measured. The microphone's clock is up to 500 ppm off the show's.

| Show rate | 60 | 59.94 | 50 | 30 | 29.97 | 25 | 24 |
|---|---|---|---|---|---|---|---|
| Pieces of 40 ms, ms | 7.7 | 6.1 | 16.2 | 10.4 | 7.8 | 27.5 | 9.5 |
| Pieces of 60 ms, ms | 17.7 | 16.3 | 26.2 | 20.4 | 19.0 | 27.5 | 21.0 |

## 5.4 System sound and virtual devices on Linux

Rows: AU-011, OR-010. With a real card, run `pipewire_daemon.sh` and `pipewire_virtual.sh` once and then: play music in a browser, admit it with `$R source admit music screen 1 30 audio`, and use FreeMix's virtual microphone and camera in a video call program. **Already proven.** PipeWire, WirePlumber, `pw-record`, GStreamer and FFmpeg. Programs that know only V4L2 do not see the camera without the `v4l2loopback` module. **Pass.** No hole in the sound for 30 minutes.

---

# Sitting 6. Displays, monitors, HDR, projectors

**Bring.** Two external displays, one of them HDR; a projector; a touch display; a calibrated waveform monitor or a colour probe with software; a computer with three video outputs. Calibrated colour bar and ramp files.

**Install.** Nothing besides 0.2. Test Mac and Linux; name the desktop.

**Time-independent preparation.** `freemix-cli display-output-set show.freemix 1 display=index:1,source=program,mode=current,scaling=fit` and the same for slot 2 with `source=multiview:1`; start with `--display-presenter`.

## 6.1 Full-screen outputs

Rows: OR-011, SW-004, SW-012.

**Already proven.** Stand-in: the daemon tests and `--diagnostic-display-inventory`. No screen.

**Steps**

1. `$R display inventory`. Names, modes and HDR state agree with the system.
2. `$R display set 1 display=id:ID,source=program,mode=1920x1080@60,scaling=fit,hdr=auto`, then `fill`, `stretch`, `1:1`.
3. Both displays show different sources for an hour. No desktop, bar or cursor is seen; move the mouse over them.
4. With an output's window in front, press Escape. In the code this stops the whole daemon on macOS, with its streams and recordings, and does nothing on Linux, so do it on a test show. Write down what happens, and start the show again for the next step.
5. Pull each cable; switch the display off; change the order; let the computer sleep and wake.
6. The projector with another resolution.
7. Send a display a flash and a beep; measure the time between them.
8. During an interrupted fade to black, look at the output that shall stay clean.
9. HDR: `--linear-video` and an HDR clip, `hdr=auto`. Measure the ramp with the probe.

**Pass.** Each display finds its own picture again after a loss. No picture of the desktop on air. HDR state is told truly; `Unknown` is an answer, "on" without HDR is a fault. **Script.** None with displays. Use 3.2 step 10 for the separate four-route test. That recording cannot establish display recovery or HDR.

## 6.2 Multiview walls and touch

Row: SW-011. Open Studio's Multiview on one display and slot `multiview:2` on the other. Read the labels from three metres. Tap an input on the touch display: it goes to Preview, never to Program. Watch tally, clocks and meters for an hour. **Already proven.** Drawing in tests, and with a MultiView at every tick in `deep_daemon.sh`. Choosing which audio meters are shown visually is engineering work. **Pass.** Two walls run on their own with a different order. **Script.** None.

## 6.3 Colour

Rows: SW-009, SW-010.

**Already proven.** Through real FFmpeg 875 to 877 of 877 levels were kept in an earlier run. `still_reference.sh`: 239 stills within 1/255 of littleCMS. No test pattern was judged in the built daemon.

**Steps**

1. Play 75 % and 100 % bars, a ramp from 0 to 100 % and a 10-bit ramp through P0, then with `--linear-video`.
2. Compare Studio's scopes with the calibrated waveform monitor at the output: levels, colours, angle.
3. Read ten points with the pixel sampler; compare with the file.
4. Compare the recording: `ffmpeg -i program.mp4 -i pattern.mov -lavfi psnr -f null -`.

**Pass.** No unintended change of range, transfer, alpha or chroma. The scopes work on the monitor picture and not on the full raster; write down the difference. The index proposes limits. These stay at 8 bits: URLs, capture devices, key and fill, ISO files, live delays, RTMP. **Script.** `deep_daemon.sh` for skipped pictures.

---

# Sitting 7. A real network

**Bring.** Two computers, a managed switch, a Wi-Fi access point, a router whose NAT type you know, two mobile SIM cards of different carriers, an IPv6 connection, a rented server with a public address for TURN.

**Install.** `coturn` on the rented server; `tcpdump`; `iperf3`; a delay and loss tool such as Linux `tc netem` on a machine between the two (the sandbox kernel had none).

**Time-independent preparation.** Clocks of both computers on the same time server. P1 on the first. Write down the measured loss and delay of each path with `ping` and `iperf3`.

## 7.1 Guests through NAT and carriers

Rows: RC-001, IN-029, GX-010 (IPv6 pictures).

**Already proven.** `rtc_nat.sh`: Linux namespaces as routers, coturn between them. `rtc_daemon.sh`: loopback.

**Steps**

1. Forward one UDP port. Start with `--guest-voice 5,6 --guest-rtc 192.0.2.10:8445 --guest-rtc-public PUBLIC-IP:8445 --guest-rtc-stun STUN-IP:3478`.
2. For TURN set `FREEMIX_GUEST_TURN_SECRET` and add `--guest-rtc-turn IP:3478`, then `--guest-rtc-turn tcp:IP:3478`.
3. Join from carrier A, carrier B, a hotel or office network that blocks UDP, and home Wi-Fi.
4. TURN over TLS: add `--guest-rtc-turn-tls NAME[:PORT]`, port 443 if none is given. It needs `FREEMIX_GUEST_TURN_SECRET` and a certificate that is valid for NAME. Join from a network that lets only TLS out.
5. IPv6-only phone network: the options take IPv4 addresses. Write down whether the guest gets in by the carrier's translation.
6. Walk from Wi-Fi to mobile data while speaking.
7. With `tc netem`: loss 1, 3 and 5 %, delay 100 and 300 ms, 1 Mbit/s.

**Pass.** Each path connects or gives a reason. After a change of network the guest is back without a new invitation. **Script.** `rtc_nat.sh` in namespaces.

## 7.2 Capture nodes on two machines

Row: IN-012.

**Already proven.** `relay_seal.sh`, `relay_pictures.sh`, `relay_x11.sh`: a real node, sealed, in another process. `relay_crowd.sh` and `relay_load.sh` (0, 1, 4, 8 nodes) have run with an optimised daemon according to slot `g2-social`; the numbers were not found.

**Steps**

1. Studio machine: write `relay.json` outside the project: `{"version":1,"listen":"192.0.2.10","port":9480,"sealed":"/ABSOLUTE/studio-keys"}`. `freemixd relay code --dir /ABSOLUTE/studio-keys`.
2. Node: `freemix-capture-node relay-sources`, `freemix-capture-node relay-code --key-dir "$HOME/node-key"`.
3. Compare both codes over the telephone. `freemixd relay approve --dir /ABSOLUTE/studio-keys --node-id cam --code CODE --sources screen,camera,application_audio`.
4. Input: `freemix-cli input-add show.freemix 4 "Node" device:relay:cam:KEY`. Start the daemon with `--capture-relay "$PWD/relay.json" --allow-capture 4`.
5. Node: `freemix-capture-node relay --studio 192.0.2.10:9480 --studio-code CODE --key-dir "$HOME/node-key" --node-id cam --screen 1 --desktop-sound`.
6. Film the node's clock and Program together: this is the delay. Over cable, then Wi-Fi.
7. Slow the path to 20, then 5 Mbit/s. Pull the cable for a minute.
8. `$R relay revoke cam CODE`. The picture ends at once.
9. A third machine asks for handshakes without end while the node reconnects.
10. Capture the traffic. No picture or name may be readable.

**Pass.** Quality falls first, then pictures are left out, and the delay does not grow. The delay and loss that FreeMix reports agree with the film. There is no Windows agent. **Script.** As above, on one machine.

## 7.3 SRT, RTSP, HLS and OMT over distance

Rows: IN-015, IN-017, IN-018, IN-019, OR-009, OR-005 (path).

**Already proven.** `url_impair.sh`: return within 5.1 s, 7.8 s for a stalled SRT listener, sound within 20 ms, with a proxy instead of a kernel. `srt_daemon.sh` with srt-live-transmit, MediaMTX and FFmpeg. `omt_daemon.sh` and `omt_rates.sh` with libomtnet over loopback; at most 6 of 1,913 pictures missed in an optimised build.

**Known not to be met.** The default launcher refuses SRT rendezvous. The explicit `--srt-rendezvous-ffmpeg` option requires a separately qualified FFmpeg. Record both peers' versions, first run `srt_rendezvous.sh` with that binary and require real pictures and audio in both directions before scoring recovery. The local Mac FFmpeg reported no SRT protocol. A link that loses packets is not usable for a capture node: at 80 ms round trip and 1 % loss 0.6 pictures a second arrive.

**Steps**

1. `--srt-input 3=listener:192.0.2.10:9000` on one, with that machine's own address, and a sender on the other machine; the passphrase is in the project. Do not add `--allow-network-input 3`: the daemon refuses both grants for one input. Then caller. Loss of 1 and 5 % with `tc netem`.
2. Two hours, then compare sound and picture as in 3.1.
3. A real IP camera with a login: `--network-secret NAME=FILE`. Pull its power.
4. OMT: machine A `--omt-output 1=192.0.2.10:6400 --omt-allow-peer 192.0.2.11 --omt-advertise`; machine B `--omt-input 4=192.0.2.10:6400`. Then by discovery: `--omt-discovery IP:PORT` and `--omt-input 4=NAME@192.0.2.10`.
5. 1080p60, 720p120 and UHD on a 1 Gbit/s and on a 10 Gbit/s link.
6. Discovery across Wi-Fi and two VLANs. mDNS does not cross them; only the discovery server does.

**Pass.** IN-015: it reconnects and the buffer stays bounded. IN-018: found, connected, preview at low bandwidth, tally, alpha, one lost sender costs only itself. **Script.** As above.

## 7.4 Wi-Fi, IPv6, multicast, names

Rows: RC-014, OR-017, RC-006.

1. `https://mixer.local:8443` from iPhone, Android, Mac and Windows. Then with two access points.
2. Tally delay over a busy Wi-Fi: run `iperf3` beside it. Compare with the film of 2.1.
3. LiveLAN with 32 viewers: `$R live-lan status` against the switch counters.
4. IPv6: the control listener refuses IPv6 addresses. Write down which listeners take one.
5. Multicast tally of step 4.15 across a switch with IGMP snooping.

**Pass.** As in 2.1, 2.5 and sitting 4. **Script.** `web_conditions.sh` models delay, loss and silence.

---

# Sitting 8. Third-party products and accounts

**Bring.** A Windows computer with a licensed vMix 29 and OBS with the OMT plugin; a hardware RTMP encoder and a hardware SRT encoder; accounts of your own on YouTube, Twitch, Facebook, Bluesky, Google; DaVinci Resolve, Premiere Pro, Final Cut Pro, Avid; Photoshop, Illustrator, Inkscape; a DVD drive and unencrypted discs you authored or may freely play; a vendor scoreboard with a data output.

**Install.** The programs above; `mediamtx` as an independent receiver.

**Time-independent preparation.** Test accounts with private or unlisted streams. Never paste a key on a command line. Make a two-minute show with a counter in the picture and a tone.

## 8.1 vMix API

Row: RC-009.

**Already proven.** Real programs: `vmix_daemon.sh`, `vmix_compat.sh`, `vmix_clients.sh` and `vmix_desks.sh` passed three times in a row: Companion's module, node-vmix, a client written from the public pages, and vMix's own example scripts. 684 of 775 function names are mapped, 91 are refused with a reason; some of the mapped ones ran only against a probe. Not one comparison with a real vMix.

**Steps**

1. Start with `--vmix-listen 127.0.0.1:8099 --vmix-http-listen 127.0.0.1:8088`. Both are loopback. Run clients on the same machine or through a tunnel.
2. Build the same show in vMix. Fetch the state document of both; compare field by field.
3. Send the same 50 common functions to both, one after another; compare the state after each.
4. Use Companion, a vMix controller app and one of your own scripts for a ten-minute show.
5. Pull `SetFader` to 128 with a controller, finish the T-bar on `/room`, and go on to 255. In FreeMix Program must stay on the new picture. Do the same in vMix, finishing the T-bar there by hand, and write down what it does: FreeMix differs here on purpose, and vMix's own behaviour was never tried.
6. `--vmix-tcp-role viewer`: switching must be refused.

**Pass.** The same command gives the same visible effect, or FreeMix refuses with a reason. FreeMix has 8 overlays, vMix 16. `SetFader` after somebody else has finished or cancelled the T-bar is the one intended difference (step 5; README, "vMix controllers: where `SetFader` differs from vMix"). **Script.** The four above.

## 8.2 OMT with vMix and OBS

Rows: IN-018, IN-019, OR-009. Send from vMix and OBS to FreeMix and back, as in 7.3 step 4. Check alpha, 10 bits (`--omt-output-mode 1=vmx10`), tally, sound, 1080i, four outputs at once, restart of each side. **Already proven.** Only with libomtnet and libvmx. **Pass.** As in 7.3; no wrong colour at the edges of alpha. **Script.** `omt_daemon.sh` against the reference.

**Direct replay storage (IN-019, OR-016).** Run `replay_vmx.sh` with
a built daemon and CLI. Repeat [the replay setup](README.md#direct-omt-replay)
with a separate sender. Save the original full progressive VMX1
packets and the matched PCM samples at the sender. Compare every
accepted payload byte and each sample per channel in the recovered
store. Include alpha, 10-bit colour, a fractional frame rate and four
channels. Check fields, preview frames and missing sound leave holes.
Disconnect while a picture is in flight, reconnect at the same sender
timestamp and verify no old frame is paired with the new sound.
Reopen after an interrupted write. Verify the last whole pair survives
and no partial pair appears. Score display and export separately.
Both use an 8-bit rendering path. The independent sender and built
daemon trials remain open.

## 8.3 Streaming services

Rows: OR-005, OR-006, OR-007.

**Already proven.** `tls_daemon.sh`: only a server with a good certificate gets the key (its result is told by slot `f-sink`). `ladder_daemon.sh`, `restart_daemon.sh`. Five network publishers at once only with scripted encoders.

**Steps**

1. Set the targets in the project on page 1 or 2 of Studio; the CLI starts and stops them. Launch with `--allow-stream ID` for each of five: YouTube RTMPS, Twitch RTMPS, Facebook RTMPS, an SRT receiver, your own MediaMTX.
2. `$R outputs start all --wait`, `$R stream status 1`, `$R outputs stop stream:3 --wait`, `$R outputs retry stream:3`.
3. Record at the same time. Block one service in the firewall for two minutes.
4. A wrong key; a key that is taken back while on air; the backup address.
5. Two hours to each service. Look at the health page of the service.
6. A ladder to one service: `--stream-rendition ID=1280x720:3000:128`.
7. Read the log and the process list. No key may be there.
8. Hold one encoder open after requesting stop, first with a stalled publisher and then with its final pipe held by a helper after exit. Measure request to completion and save the stated outcome. The original deadline must hold, no vanished process may receive a signal, and the other four streams and the local recording must keep advancing.

**Pass.** One failing service never touches the others or the recording. FreeMix's state and the service's agree. **Script.** `tls_daemon.sh`, `srt_daemon.sh`.

## 8.4 Physical encoders into FreeMix

Row: IN-016. FreeMix listens for RTMP on loopback or on a private address with listed peers. The file for `--rtmp-publishers`:

```json
{"version":1,"listen":"192.168.50.1","port":1935,
 "trusted_tunnel":{"peers":["192.168.50.2"]},
 "publishers":[{"input":3,"app":"live","key_sha256":"SHA-256 OF THE KEY","channels":2}]}
```

The key travels in plain text: use a cable or a network of its own. Send eight hours; pull the encoder's power; change its size and rate; send a wrong key; store it with `--rtmp-record 3=/ABSOLUTE/cam3.mp4`. **Already proven.** FFmpeg as a sender (`url_impair.sh`, `replay_direct.sh`). **Pass.** It returns by itself, sound stays with the picture, a wrong key is refused. RTMPS ingest does not exist: engineering work. **Script.** As above.

## 8.5 Social platforms and data services

Rows: GX-010, GX-003, GX-004.

**Already proven.** `social_feed.sh` with a real IRC server: passed three runs on 24 December. Platform answers were recorded replies. `data_daemon.sh` with PostgreSQL, SQLite, HTTPS and workbooks. `data_mysql.sh` with MariaDB and MySQL 8.0: passed on 24 December.

**Steps**

1. Write the file for `--social FILE`. Sources are `youtube` (`live_chat_id`), `twitch` (`channel`, `login`), `bluesky` (`post`), `facebook` (`object`, `version`), `irc` (`url`, `channel`, `nick`). A key is named by `secret_env` and starts with `FREEMIXD_SOCIAL_`.
2. Pair a device and open `/social`. Send 50 messages from a second account to each platform: long ones, emoji, Arabic, a link, a picture.
3. Approve, hide, take to a title. Hide a message that is on air: it leaves the title.
4. Delete a message on the platform. Write down what FreeMix does.
5. Let a key expire. Watch the limits of the platform for four hours.
6. A Google sheet that is published as CSV, through `--data-feeds FILE`. Change a cell; time it to the title. A sheet that needs a login: no evidence was found that it works.
7. The vendor scoreboard: whichever of file, HTTPS, push or line stream it offers. `$R feed preview ID 0`, `$R feed resume ID revision:N`.

**Pass.** Nothing reaches a title without approval. No secret in the log, the project or a support bundle. Zoom meeting chat is read from the file that Zoom saves or from signed web requests; it met only a stand-in (`zoom_chat.sh`). Try it with a real meeting. **Script.** As above.

## 8.6 Editing programs and drawing programs

Rows: OR-004, OR-013, OR-016, GX-008.

**Already proven.** `replay_export.sh`: a reel rebuilt from its CMX3600 list, 240 of 240 pictures. `replay_edl.sh` reads lists with OpenTimelineIO: passed on 24 December, 473 of 473 pictures. No editing program.

**Steps**

1. Record two cameras: `--allow-capture 1 --allow-capture 2 --record-iso 1=/ABSOLUTE/cam1.mp4 --record-iso 2=/ABSOLUTE/cam2.mp4 --allow-replay 1 --allow-replay 2 --replay-dir /ABSOLUTE/replay --replay-export-dir /ABSOLUTE/exports`.
2. `$R reel create Test 1:1 2:2,speed=50,dissolve=15`, `$R reel export 1 /exports/test.mp4 --wait`.
3. Import the cut list and the camera files into each editing program, at 25, 29.97 drop frame, 50 and 59.94.
4. Compare its timeline with `test.mp4`: first and last picture of each clip, the dissolve, the slow clip, the markers.
5. Save real drawings from Illustrator, Inkscape and Photoshop: text, gradients, groups, a mask. `freemix-cli svg-import show.freemix a.svg --layers objects`, `freemix-cli psd-import show.freemix a.psd --text editable`. Compare with the picture that the program exports.

6. For OR-004 use a source that supplies both burned-in counters and measured camera timecode. Record for four hours. Introduce a jump, a missing label, a hold, a delay and a file split. For each recorded picture compare the burned-in label with `files[].source_timecodes` in the session manifest. A run covers session offsets from `start` up to but excluding `end` at the supplied camera rate. Repeat it with a camera at half and at twice the show's rate: a held picture has the label of the frame before. Unknown offsets must have no label, and `source_timecodes_known_to` must be absent from the finished manifest. Check the repaired manifest too. The common session timecode and edit list must stay aligned through every change.

**Pass.** Every cut on the same picture. FreeMix lists what it left out of a drawing, and nothing is missing without a warning. **Script.** As above; `svg_reference.sh` compares with librsvg.

## 8.7 DVD

Row: IN-007. The row asks for Windows; do it on Linux too. Copy an unencrypted `VIDEO_TS` folder. Start with `--dvd 3=/ABSOLUTE/VIDEO_TS --dvd-start 3=menu`. `$R disc 3 menu root`, `$R disc 3 move down`, `$R disc 3 press`, `$R disc 3 title 2 1`, `$R disc 3 audio 2`, `$R disc 3 subtitles 1`. Try three discs by different authoring programs, 4:3 and 16:9, NTSC and PAL. **Already proven.** A synthetic folder with scripted decoders. **Pass.** Menu, sound, subtitles and aspect are right. A protected disc is refused. **Script.** None with a disc.

---

# Sitting 9. Languages

Row: RC-016. Also RC-018 (every control explains itself in every shipped language).

**Bring.** One person who reads Spanish as a first language and one who reads Arabic as a first language. Both should know live production, or sit beside somebody who does. A phone and a computer for each. A Mac for Studio in Spanish.

**Install.** P1 with `--locale-dir "$PWD/blood/locale"`, and additionally `--guest-voice 5 --telestrator 9 --social FILE --live-lan-listen 0.0.0.0:8446`, so that every page exists.

**Time-independent preparation.** Print the word list of the trade that you want to use (Program, Preview, cue, take, overlay, bus, tally). Decide each once. Then judge every page against the list.

**Automated evidence.** Earlier runs of `catalogs_smoke.sh`,
`cli_languages_smoke.sh`, `catalogs_layout.sh` and
`catalogs_layout_daemon.sh` checked catalogue loading, output for programs
and right-to-left layout. On 27 December the verifier exported 10,718
messages and found Spanish text for all of them. The Arabic draft had
all 1,256 CLI, 1,023 web, 118 guest and 110 drawing entries, plus 6,573
Studio entries. Both languages still need a human review. Repeat the
layout checks with the current files on all three browser engines.

## 9.1 What both reviewers check, on every surface

1. The meaning is right, above all in warnings, in what stops or deletes, and in reasons why a control is off.
2. One word for one thing, everywhere.
3. The form of address is the same everywhere.
4. Plurals with 0, 1, 2, 3, 11 and 100.
5. Numbers, dates, times and units.
6. Nothing is left in English that should not be. Names of commands, keys and options stay as they are.
7. Nothing is cut off or overlaps, also at 200 % zoom.
8. The screen reader pronounces it (VoiceOver or TalkBack in that language).
9. Arabic only: the page runs from right to left; arrows and sliders point the right way; time lines, clocks, fader scales and `Program`/`Preview` order make sense; Latin names, numbers and "#2" inside a sentence stand in the right place; an Arabic input name inside an English page too.

## 9.2 List of surfaces

| Surface | How to see it | Spanish | Arabic | What to provoke on it |
|---|---|:-:|:-:|---|
| CLI help | `freemix-cli --lang es help`; `freemix-cli --lang ar --locale-dir "$PWD/blood/locale" help`. The two options stand before the command. | yes | yes | Read all. |
| CLI errors | wrong commands, a stopped daemon, a wrong token, `doctor` | yes | yes | At least one of each kind. |
| CLI answers | `$R status`, `record`, `stream`, `source list`, `alerts`, as `freemix-cli --lang es remote 127.0.0.1:8871 ...` | yes | yes | Running, failed, unknown. |
| Start and sign in | `/`, `/login`, `/pair`, `/whoami` with `?lang=es` or `?lang=ar` | yes | yes | Expired link, wrong code. |
| Status | `/status` | yes | yes | An alert, a lost source. |
| Control room | `/room` | yes | yes | A failed stream, a stop, a lost connection. |
| Operator | `/operator` | yes | yes | Black, overlay, a padlock. |
| Replay | `/replay` | yes | yes | A mark without a camera. |
| Titles | `/titles` | yes | yes | A conflict of two editors. |
| Presenter | `/presenter` | yes | yes | No deck; last slide. |
| Mixer | `/mixer`, `/mixer/buses` | yes | yes | Solo, a muted bus. |
| Inputs | `/inputs` | yes | yes | Offline, paused, closed. |
| Tally | `/tally`, `/tally/1` | yes | yes | On air, preview, unknown, revoked. |
| Listen | `/listen` | yes | yes | No channel; channel taken away. |
| Guest | `/guest` from an invitation | yes | yes | Camera refused, waiting, admitted, muted, removed. |
| Drawing | `/draw` | yes | yes | Each tool, clear, no permission. |
| Social | `/social` | yes | yes | Approve, hide, a platform that fails. |
| Viewer | the LiveLAN address | yes | yes | Wrong PIN, full, ended. |
| Studio, 40 pages and windows | table in 1.1, `--lang es` | yes | partial | Repeat step 7 of 1.1 with the external catalogue loaded and unloaded. |
| Help of a control | hover, Help menu, `?` list on pages | yes | web only | Every control that is off. |

For each line write: surface, language, the English text, the present text, the better text, why.

## 9.3 Handing in corrections

*Arabic.* Edit `blood/locale/ar.po` with a gettext editor such as Poedit. Change only `msgstr`. Leave `msgctxt`, `msgid` and words between `${` and `}` or `%` alone. All six plural forms are needed. When all is reviewed, change the line `X-Review` and the comment at the top; do not write the reviewer's name there.

*Spanish.* The Spanish stands beside the English in the code (`"English", "Español"`). There is no file to edit. Export it, correct the export, and give the list to a developer, who puts it into the code.

```sh
cd blood
dist/freemix-verify catalogs export /tmp/texts ..     # messages.pot, en.po, es.po
cp locale/ar.po /tmp/texts/
dist/freemix-verify catalogs check /tmp/texts ..      # every .po against the source
msgfmt --check -o /dev/null locale/ar.po
```

The export covers the CLI, the pages and Studio. `ar.po` covers a part of Studio's windows, and its header says so; what is missing appears in English.

**Pass.** `catalogs check` accepts the file with all texts translated. Both reviewers have gone through every line of 9.2, and every correction is in or answered. **Script.** The layout and catalogue scripts; after corrections run them again. None judges meaning.

---

# Sitting 10. Windows

**Nothing runs on Windows yet.** There is no build, no installer, no test and no script for it. All 106 rows name `windows-tier1` in their `capability_profiles`; IN-007 and IN-030 name only Windows. None of these profiles can be certified today, whatever device you bring. This is engineering work, not a sitting.

Known to be missing: screen capture (IN-011), a capture agent (IN-012), sound devices (IN-005, AU-003), a signed virtual camera and sound driver (OR-010, AU-011), displays (OR-011), Studio (its windows are AppKit).

What a person with a Windows computer can do now: use it as a client. Its browsers open the pages of P1 (trust the authority as `WEB_HTTPS.md` says), vMix and OBS take part in sitting 8.

**Bring, install, prepare** when there is a build: Windows 11, one GPU of each maker, a camera, a sound interface, two displays. Then repeat sittings 1.5, 3, 4, 5 and 6.

---

# Sitting 11. Security review

The hand-over for the reviewer is a document of its own: `SECURITY_REVIEW.md`, beside this one. **It has the assets, trust boundaries, doors, parsers, helper processes, what was attacked and for how long, the open findings, and where to begin.** It is not repeated here.

**Bring.** A reviewer who did not write the code, with knowledge of TLS 1.3, DTLS-SRTP and WebAssembly. **Install.** As that document says. **Time-independent preparation.** A build of a fixed commit and a daemon on a test network.

The TLS, HTTP and cryptography come from Blood's own packages, which call themselves unaudited and pre-alpha. They stand in front of every port, so the review has to cover them too.

Rows that need it, and what the review closes in each:

| Row | What the gap names |
|---|---|
| IN-012 | "The cryptography is unaudited" (sealed relay) |
| RC-001 | "the cryptography is unaudited" (WebRTC); the daemon's own help says so too |
| RC-007 | "independent TLS review before production LAN use" |
| RC-011 | "nobody outside has reviewed the runtime" (WebAssembly) |

**Scripts for the reviewer to repeat.** `hostile_access.sh`, `hostile_ports.sh`, `hostile_text.sh`, `vet_daemon.sh`, `tls_verify_matrix.sh`, `tls_daemon.sh`, `relay_seal.sh`, `relay_crowd.sh`, `url_secret_daemon.sh`, `wasm_spec.sh` (25,920 checks pass, 523 are left out).

**Pass.** A written report without open findings of high severity, and an answer to each other finding. The other parts of these rows need sittings 2 and 7 as well.

---

# Sitting 12. Storage, power loss and long soaks

**Bring.** A production machine that you name (CPU, memory, GPU, disks). An internal SSD, a USB hard disk, a network share, a small partition or stick that may fill up. A switchable mains plug, and a machine without a battery that may lose power. A second machine that records Program from outside.

**Install.** Linux; `strace` for the journal scripts. Build optimised programs.

**Time-independent preparation.** Put the programs into one folder and call it `FM_BIN`. `FM_WORK` is an empty scratch folder. Run the scripts from `blood/`. Leave the machine alone while it measures. Some scripts install packages as root: use a machine that may be wiped.

```sh
cd blood
export FM_BIN=/ABSOLUTE/dist FM_WORK=$(mktemp -d)
```

## 12.1 Power loss and failing disks

Rows: OR-002, OR-003.

**Already proven.** Killed processes, not lost power: `restart_daemon.sh` (five kills, three passes), `daemon_stop.sh` (3 x 1,200 runs, no hang, no bad recording), `daemon_crash.sh` and `journal_crash.sh`, `journal_errors.sh`, `journal_order.sh` with a full disk and broken system calls (`daemon_crash.sh`: 315 kills in 755 s on 24 December, no fault). `recorder_load.sh` passed on a loaded machine.

**Steps**

1. Two recorders with different sources, sizes and rates on two disks: `--record-program /DISK1/a.mp4 --record-program-2 /DISK2/b.mp4 --record-output 1 --record-output-2 2 --record-size-2 1280x720 --record-segment-seconds 600 --record-fallback-dir /DISK3/fallback`.
2. Edit the show with the CLI once a second and keep each answer.
3. Cut the mains at a random moment. Twenty times.
4. Switch on. Start the same command. Play every file; `ffprobe` each. How many seconds are missing at the end of each? Is each edit that was answered still there?
5. Pull the USB disk while it records. Fill the small partition. Disconnect the network share for two minutes.
6. Slow the disk with other traffic. Read `$R stats`: late and skipped pictures.

**Pass.** Every file plays or is repaired, with a bounded loss. Every acknowledged edit is there. A failing disk of one recorder leaves the other whole and Program untouched. The row says "bounded" without a number; `restart` files go on as `-002`, nothing old is overwritten. Recovery covers the managed MP4 only. **Script.** As above for killed processes. Losing power has no script.

## 12.2 Speed on the production machine

Rows: IN-009, IN-010, IN-020, IN-021, IN-022, IN-023, SW-002, SW-003, SW-009, SW-015, OR-002, OR-012, OR-017, RC-008.

`sh tools/e2e/perf_show.sh` runs each row's scene with files at 1080p30 and 1080p60 and prints PASS or FAIL; `PERF_SCENES`, `PERF_RATES`, `PERF_SECONDS`, `PERF_CPUS` choose. `sh tools/e2e/deep_daemon.sh` does it in 10 bits. `sh tools/e2e/stinger_paging.sh` plays eight Stingers of 1080p.

**Already proven.** One table on 8 of 32 virtual cores, before the later speed-ups: at 1080p30 base, delay, recorders and sockets passed; mixes, transitions, sequences, vertical, stingers, replay and LiveLAN failed; layers, virtual set and effects could not be measured. A crossfade was later cut to 6.6 ms a picture at 1080p30 and still went over 16.7 ms at 1080p60. In 10 bits 1080p30 ran 60 s without a skipped picture; 1080p60 held with 0 of 3,753 skipped "without room to spare".

**Steps.** Run the three scripts on the named machine with `PERF_SECONDS=600`. For IN-009 use a folder with 1,000 photos of full size on the USB disk and on the share. For OR-012 select eight cameras. Assign one directory per camera on independent disks with `--replay-camera-dir ID=DIR`. Keep the main replay directory and export directory separate. Measure occupancy and verify the `--replay-max-mib` limit. Repeat with every camera sharing one physical disk and identify which disk sets the limit. The synthetic `replay_roots.sh` runs used separate directories on one filesystem.

**Pass.** Every row PASS, no skipped picture. **Until then this is mostly engineering work and not certification.**

## 12.3 Soaks

Rows: AU-004, AU-006, IN-003, IN-016, IN-026, OR-001, OR-015, and Profile A.

**Previous results.** A 600-second 720p30 mixed run passed all 16 checks, including both recordings and loopback HLS, SRT and RTMP. See the [test record](TEST-RUNS.md) for the build, duration and limits. Earlier results include 30 minutes of random edits with flat memory (`admit_sources.sh` with `ADMIT_SOAK_S`) and ten minutes of 1080p60 OMT.

**Steps**

1. `SOAK_SECONDS=7200 SOAK_DIR=/ABSOLUTE/soak SOAK_DETACH=1 sh tools/e2e/soak_show.sh`, then `SOAK_DIR=/ABSOLUTE/soak sh tools/e2e/soak_poll.sh`. Use a new, empty directory and at least eight cores. At 720p allow 110 GiB for ten minutes or 180 GiB for two hours, including a 15 GiB free-space floor. Retained events can pin media outside the replay window.
2. Repeat with `SOAK_RESTARTS=4` in a different empty directory.
3. Profile A for four hours with real sources: eight 1080p60 sources, four with sound; two scenes of four layers; two multiviews; one recording; one encode to two destinations; four ISO recordings.
4. The 24-hour show and the 72-hour run of the spec, section 7.
5. A clip that grows for four hours is played while it grows (IN-003).
6. OR-015: a schedule of 200 items over 24 hours with real media, across a daylight saving change and three kills. `schedule_restart.sh`, `schedule_late.sh` and `schedule_clock.sh` do it in short.

**Pass**

- Profile A: no break in Program sound, no lasting difference of sound and picture above 20 ms, no picture dropped by FreeMix after warm-up, bounded memory.
- `soak_judge.py`: the daemon grows by at most 40 MiB an hour, its children by at most 80 MiB an hour.
- OR-015: an item that is joined late is at most 0.20 s behind.

**Script.** `soak_show.sh`, `admit_sources.sh`, `schedule_restart.sh`. None for 24 or 72 hours with devices.


---

# Live visual extensions

These are the eleven [extension criteria](extension.md), tracked separately
from the 106 product rows. Use the [operator guide](LIVE-VISUALS.md) for
show setup. Check each result against [the run record](TEST-RUNS.md).
A checklist entry does not imply a pass. Record the build, hardware,
display mode, rational show rate, helper versions, selection keys and
independent measurements. Keep the original media and the job logs.

Run each script from `blood/` with a fresh private work directory and
matching programs from [the manifest](tools/e2e/MANIFEST.tsv). For
example, on an equipped Linux host with the built binaries in `dist/`,
the long clock test can be run directly outside the short test timeout.

```sh
export FM_BIN="$PWD/dist"
export FM_WORK="$(mktemp -d)"
BEAT_PROOF_SECONDS=3600 BEAT_FPS=30000/1001 sh tools/e2e/beat_launch.sh
```

## Helpers, controls and the clock

| Row | Exercise | Evidence needed for acceptance |
|---|---|---|
| VJ-001 | Run `effects_helper.sh` and `visual_plugins.sh`. In a second show use third-party FFGL 2.x plug-ins of all three roles. Reopen on a station missing a selection. Repeat with a delayed, exiting and over-budget test worker. | Compare scan results and every parameter with the plug-in's inventory. Save edits from the page, surface, agent and automation. Show the recording, one-frame layer timing, plain pictures from the missed ticks, counters, backoff, disabled key and explicit recovery while a sibling continues. |
| VJ-002 | Use the same helpers with ISF 2 files of known reference output. Change one shader while live, then introduce an error and correct it. | Compare typed defaults and ranges, time and date, audio, images and every pass against an independent renderer. Include float, sized and persistent buffers. Save line diagnostics, the last good picture and frame timings across reload. |
| VJ-003 | Run the hour test. Drive a physical MIDI link with another clock. Exercise tap, transport, position, nudge, halve, double, resync, jitter, disconnect and return in both directions. | Compare recorded cuts, fades, cues and clips with independently calculated nearest beat, bar and phrase frames over the whole hour. Save MIDI timestamps, the loss alert, held tempo and resumed phase. |
| VJ-004 | Run `modulation_daemon.sh` and `visual_plugins.sh`. Exercise each numeric target with waves, steps, envelopes and audio. Change a base value, stack routes, mute, remove and reopen. | Show the predicted value and recorded picture for each frame, including range limits, response, smoothing and return to the base. Save the displayed cost, bounded route count and unchanged journal revision during playback. |
| VJ-006 | Send identified test tones, impulses and silence independently to strips, Master, Program, Monitor, auxiliaries and project buses. Include a processed bus with no output. Observe a shader and FFGL worker at once. | Compare the waveform, envelope, eight bands, spectrum, gain and onsets with the captured stereo signal. An impulse must register within two frames. Pictures must agree with sound within two frames. Verify silence and repeat while sharing a tap under load. |

## Deck, outputs and peers

| Row | Exercise | Evidence needed for acceptance |
|---|---|---|
| VJ-005 | Run `clip_grid.sh`, `vj_clips.sh` and `vj_prepare.sh`. Fill four rows and eight columns with movies, stills, live pictures and generators. Test each trigger, loop, speed, beat length, blend, effect, group, solo and bypass. | Match the first recorded frame to the armed tick for single and column launches. Demonstrate both crossfader endpoints and midpoint. Remove a clip and retain the previous picture with an identified error. Verify saved choices after reopening. |
| VJ-007 | Start with `daemon_modes.sh`. Use two overlapping projectors and an independent camera fixed to the screen. Calibrate the camera before measuring. Save and reopen the show. | Measure corner and mesh geometry within one display pixel. Keep the measured overlap ramps, gamma, masks, black floor, rotation and flip. Compare the clean recording and stream with the mapped output, including a selected test grid and display loss. |
| VJ-008 | Start with `lighting.sh`. Use an isolated test installation with a second Art-Net 4 and sACN implementation. Learn an 8-bit and a paired 16-bit control. Select interfaces and universes explicitly. | Capture values, sequence, priority, takeover and loss timing. Compare pixel maps against sampled Program values and measure the send bound. Check Program timing during the manifest's invalid-packet and overload cases. |
| VJ-009 | Run `vj_hap.sh`, `clip_grid.sh` and `texture_capacity.sh`. For the measured trial use `sh tools/e2e/texture_capacity.sh --1080p60` with six independent readers. Import a fresh copy next to a numbered source, cancel another import, then try HAP, Alpha, Q and DXV media from an independent writer. | Save progress, unchanged originals, alpha and decoded frame IDs through loop, reverse, hold and jumps. A jump must reach the exact picture in at most two show frames. Record distinct 120-frame trials at four and five layers. Require a prediction of six before starting the sixth, then confirm six at 1080p60 from the recording and reader clocks. The default 384×216 test can report an unknown estimate. |
| VJ-010 | Run `pipewire_texture.sh` on Linux with GStreamer and an isolated PipeWire session. Require the exact frames, the expected `pipewire_shm` transport, transparent resize margins, a new serial on replacement and unchanged late and skipped counts after killing each peer. Repeat on real desktops with independent PipeWire, [Syphon](LIVE-VISUALS.md#syphon-on-macos) and Spout peers. On the Mac, check that `syphon_metal` appears only with a live peer. Verify orientation, alpha and the loss of signal after disconnect. Resize, rename and restart the peer. | Verify discovery, alpha, dimensions, reconnection, no missed Program frames and the actual buffer transport. Record each platform separately. A virtual camera alone does not demonstrate this row. |
| VJ-011 | Once an authorized Link integration is available, start with it off. Join and leave an independent session, adjust tempo and phase from each side, toggle transport following and interrupt the network. | Measure phase error against the independent peer for one hour, bounded by 10 ms. Save the held tempo across loss and proof that a fresh show stays out of the session by default. |

---

# Index: all 106 rows

The status is that of `roadmap.toml`. Every row also needs sitting 10 for its Windows profile; that is not repeated. "Engineering work" means that a sitting cannot close that part.

**Pass limit.** The last column says when a row passes. It is held *in addition* to the "Pass" lines of its sittings and to
three rules for every row: nothing crashes, Program sound and picture have no fault, and each action happens exactly once.
Where a limit names something that is still engineering work, the row cannot pass before that is built.

- **S** follows from the acceptance text in `roadmap.toml` or from `docs/spec/testing-and-performance.md` (20 ms, no dropped picture, 4 h).
- How often a thing is repeated (10 of 10, 20 of 20) and "0 mixed" sound levels in dBFS are proposals, also after an S.
- **C** is a limit that a script in the tree already holds.
- **P** is **proposed here**. Nobody has agreed to it. Whoever owns the product should confirm or change these before the first sitting.

"Skipped pictures" are those that `$R stats` counts after 60 s of warm-up. A delay is measured on a film at 240 pictures a second.

**Judges.** Where no number is right, a person decides, in writing, with a picture or a recording for each fault. Nobody judges code that they wrote. The names go into the plan of the sitting and not into this file.

| Judge | Who |
|---|---|
| Operator | has directed at least ten live shows with vMix, OBS or a hardware switcher |
| Sound | a working sound engineer, with closed headphones and a meter |
| Colour | a colourist, with a calibrated monitor and scope |
| Graphics | a title or graphics operator |
| Screen reader | uses VoiceOver or NVDA every day |
| Language Spanish, Language Arabic | a native speaker who knows broadcasting words |
| Security | from outside the project; see sitting 11 |

| Row | Capability | Status | Sitting | Pass limit or judge |
|---|---|---|---|---|
| IN-001 | Local camera/capture inputs at SD, HD, UHD; common progressive and int | exercised | 1.5, 3.1 | P: 10 of 10 replugs return within 10 s with the same input ID; S: sound within 20 ms |
| IN-002 | Vendor capture adapters through the FreeMix capture SDK: Blackmagic, A | adapter | 3.1, 3.2, 3.3; AJA and Bluefish444 adapters are engineering work | P: 5 of 5 pulled cables are reported within 2 s and come back within 10 s; every unsupported feature refused by name |
| IN-003 | Video files and growing files | exercised | 12.3 growing files, 1.1 end triggers and re-cue | S: position exact to the frame, in 20 of 20 seeks; no skipped picture while the file grows for 4 h |
| IN-004 | Common containers/codecs: MP4, MOV, MKV, MXF, MPEG-TS, AVI and license | exercised | needs no sitting: engineering work left (raw AAC start, other colour spaces and metadata) | S: size, rate, colour, rotation, channels and interlace of every golden file as `ffprobe` tells them, 0 differences |
| IN-005 | Audio files and multichannel audio-only devices | exercised | 5.1, 1.6 | S: every channel where the map says, 0 mixed; C: gap 0 samples in `audio_patch.sh`; P: drift below 1 ms over 2 h |
| IN-006 | Media List input | exercised | 1.1 page 28 including measured lengths, filtered selection and transport | P: lengths within one frame; 50 automatic changes in order, none black |
| IN-007 | DVD/menu input where platform and licensing allow | exercised | 8.7 | P: 3 discs of 3, every menu button reached; judge Operator for subtitles and aspect |
| IN-008 | Still image and solid color/bars | exercised | 1.4 | S: 0 uploads for each frame of a still; P: PSNR to the Linux picture 45 dB or more |
| IN-009 | Photo/slideshow input | exercised | 12.2 including thumbnails, unreadable files and a change during a queued turn | P: 1,000 photos, 0 skipped pictures, 0 missing without a name |
| IN-010 | Image sequence and stinger input | exercised | 12.2 | S: same pictures in 3 of 3 runs; 0 skipped |
| IN-011 | Local display/window/application capture with optional audio | exercised | 1.5; Windows capture and 4K speed are engineering work | S: crop and cursor right, 10 of 10 changes of size survived; P: 0 repeated pictures for more than 100 ms while the target moves |
| IN-012 | Remote desktop capture agent | exercised | 7.2, 1.5, 11; Windows agent is engineering work | S: sound within 20 ms; P: delay below 250 ms on a cable, reported delay within 50 ms of the film, back within 10 s; judge Security |
| IN-013 | Browser input | adapter | 1.7, 1.1 page 30 | P: a click shows on Program within 250 ms; memory below the page's limit for 1 h; 0 lookups of ungranted names |
| IN-014 | Presentation input | exercised | 1.1 page 38, 2.2 | P: turn on Program within 500 ms; judge Operator compares 20 slides with the original |
| IN-015 | IP stream input | exercised | 7.3 | P: back within 10 s after 10 of 10 cuts; delay after 2 h within 100 ms of the delay at the start |
| IN-016 | RTMP input | exercised | 8.4, 12.3; RTMPS ingest is engineering work | P: back within 10 s; S: sound within 20 ms after 8 h; every wrong key refused |
| IN-017 | SRT caller/listener/rendezvous | adapter | 7.3 with an explicitly qualified rendezvous encoder and receiver | P: 0 damaged pictures at 2 % loss with 4 round trips of latency; back within 10 s |
| IN-018 | Open media transport (OMT) send/receive and discovery | exercised | 7.3, 8.2 | P: found within 10 s; tally within 200 ms; other senders 0 skipped pictures when one is lost |
| IN-019 | OMT send/receive | exercised | 7.3, 8.2 | S: 0 changed bytes for supported direct replay packets; else as IN-018 |
| IN-020 | Scene/layer input | exercised | 3.4, 1.4, 12.2 | S: background and ten layers at 1080p60, 0 skipped pictures in 10 min |
| IN-021 | Virtual set | exercised | 3.4, 12.2 | 0 skipped pictures in 10 min; judge Graphics for edges, shadow and movement |
| IN-022 | Video delay | exercised | 3.4, 12.2 | S: sound within 20 ms; the delay exact to the frame, 10 of 10 |
| IN-023 | Secondary Mix input | exercised | 5.1, 12.2 | S: 15 mixes at once, 0 skipped pictures in 10 min |
| IN-024 | Program/preview-as-input | exercised | 3.1 create a Program input and take it, then check feedback in the recording | S: a loop is refused or one frame late, never more; 10 of 10 |
| IN-025 | Virtual inputs/aliases | exercised | 3.1 | S: 0 effects of a change in one alias on the other, for each of the five properties |
| IN-026 | Input lifecycle | exercised | 1.1 page 39, 3.1, 12.3 | S: each of the 11 actions done and undone once on air; 0 pictures of another source |
| IN-027 | Per-input triggers | exercised | 1.1 page 24 | S: each of the 12 triggers fires exactly once, within 1 frame of its moment |
| IN-028 | PTZ cameras | adapter | 3.5; Studio includes mouse, arrow and Mac controller nudges and Preview positions. Verify the native controller, physical recall and stops. USB control on Linux exists behind a grant; no real camera was tried. | P: stops within 200 ms of the stop request; preset within 0.5 degrees in 10 of 10; `unknown` after a lost answer |
| IN-029 | Open meeting guests | adapter | 2.4, 7.1 | S: each way of joining, 5 of 5; P: back within 15 s after a change of network |
| IN-030 | Archived-format inputs | exercised | needs no sitting: engineering work left (only the first picture of a Flash movie is imported; never run on Windows) | S: 0 silent losses: every part left out is in the report |
| SW-001 | Main preview/program switcher | exercised | 1.3, 4 | S: every cut on one frame, 100 of 100; four surfaces show the same state within 200 ms |
| SW-002 | Transition family | exercised | 1.1 recall four favourites per tab, then 12.2 | S: length exact to the frame; 0 skipped pictures at 1080p60; judge Operator for the look |
| SW-003 | Stingers | exercised | 12.2 | S: cut point exact to the frame in 20 of 20; 0 skipped with eight armed |
| SW-004 | Fade to black and T-bar | exercised | 4, 6.1 | S: full back and forth on the bar ends at exactly 0 and 1; P: no step above 2 % of its way |
| SW-005 | Eight overlay channels | exercised | 1.1 page 25 | S: 8 channels at once, 0 skipped; each output holds only its own, 0 errors |
| SW-006 | Layer designer | exercised | 1.1 page 8 | S: number and picture agree within 1 pixel; judge Operator for the mouse and the trackpad |
| SW-007 | Video effects | exercised | 1.1 layer and alias controls, 3.4 interlaced camera | S: every control changes the picture as its number says, C: within 2 of 255 of FFmpeg's; judge Colour |
| SW-008 | Keying | exercised | 1.1 key estimate and polygon controls, 3.4 real material | 0 skipped pictures at 1080p30; judge Graphics for hair, glass and shadow |
| SW-009 | 4:4:4 32-bit-class processing parity; canonical float FreeMix pipeline | adapter | 6.3, 1.4, 12.2 including ISO and delay clips. Verify input precision before scoring the output | S: 0 unintended changes; P: within 1 of 255 (8 bits) and 2 of 1,023 (10 bits) on bars and ramps; Metal to CPU PSNR 45 dB or more |
| SW-010 | Color monitoring | exercised | 6.3 check monitor resolution against a calibrated scope | P: within 2 % of a calibrated scope on bars at 100 % and 75 %; judge Colour |
| SW-011 | Two independent multiviews | exercised | 6.2 with different per-cell meter choices on each wall | S: 2 walls with their own order; P: tally on the wall within 100 ms; labels read at 3 m by judge Operator |
| SW-012 | Four independent logical outputs and clean feeds | exercised | 3.2, 6.1 | S: 4 outputs for 1 h, 0 pictures of another source |
| SW-013 | Production clocks | exercised | 1.1 page 18 | P: within 1 frame of a reference clock after 24 h, and over a change to summer time |
| SW-014 | Safe areas and aspect guides | adapter | 1.1 Studio and browser monitors, 6.2 walls, check output isolation | S: 0 guides on Program or a recording; the guides within 1 pixel of SMPTE ST 2046-1 |
| SW-015 | Vertical and arbitrary canvas production | exercised | 12.2 including a responsive scene in Fit and Fill | S: 1080x1920 at 60 pictures, 0 skipped in 10 min; judge Operator for the crop |
| SW-016 | Snapshot and freeze/live-pause | exercised | 1.1 compare a Program still with FFV1, 3.1 check freeze and sound on release | S: the still equals the picture on air, 0 bytes of difference; sound within 20 ms after the end of a freeze |
| SW-017 | Undo/redo and padlock | exercised | 1.1 edits, undo and padlocks with a second operator reconnecting | S: 100 random edits undone to the same project, 0 differences; 0 edits of a locked input |
| SW-018 | Flatten layers | exercised | 1.1 compare both scene modes and displayed cost, 12.2 under load | S: the flattened picture within 1 of 255 of the layers; its cost shown |
| SW-019 | Color grading suite | exercised | 1.2 | C: within the limits of `grade_daemon.sh`; judge Colour for wheels, curves and the split view |
| GX-001 | Text/image/shape title templates | exercised | 1.1 pages 9 and 29 | S: 0 texts cut off in 20 titles with long names; judge Graphics |
| GX-002 | Animated title designer | exercised | 1.1 page 29, 1.4 | S: every key on its frame; 0 skipped pictures; judge Graphics for easing |
| GX-003 | Scoreboards and tickers | exercised | 8.5, 4 | S: 200 of 200 key presses counted, once each; crawl moves by the same step each frame |
| GX-004 | Data sources | adapter | 8.5 | S: 0 lost or doubled rows in 1 h; P: a change on the title within its interval and 1 s |
| GX-005 | Data-to-title mapping | exercised | 1.1 page 31 | S: 0 wrong cells in 100 steps; the preview equals the air |
| GX-006 | Browser title/editor control | exercised | 2.2 | S: of two editors at once exactly one wins, 20 of 20; P: on air within 500 ms |
| GX-007 | Telestrator | exercised | 2.3 | P: a stroke on Program within 150 ms (median) and 300 ms (worst); 0 lost strokes; ten buttons work |
| GX-008 | Import pipeline | exercised | 8.6 including editable text, masks, filters and repeating patterns | S: 0 parts missing without a warning in 10 drawings; judge Graphics compares |
| GX-009 | Key/fill graphics output | exercised | 3.2 | S: key and fill never apart by a frame in 1 h, on a downstream keyer |
| GX-010 | Social moderation companion | exercised | 8.5, 7.1 | S: 0 messages on air without approval; each platform for 1 h; back by itself |
| GX-011 | Keyframe animation editor | exercised | 1.1 page 12, 1.4 including user presets and named exits | S: scrubbed and played picture are the same at 20 of 20 places; judge Graphics |
| AU-001 | Per-input mixer strip | exercised | 5.2, 5.3, 1.1 page 10, 1.6 | P: gain within 0.1 dB; solo never on Program: below -90 dBFS there; judge Sound |
| AU-002 | Master plus seven auxiliary buses | exercised | 5.1 | S: 8 buses at once; crosstalk below -90 dBFS; mix-minus the same |
| AU-003 | Multichannel audio | exercised | 5.1 | S: each of 8 channels alone in its place, others below -90 dBFS |
| AU-004 | Sample-rate conversion and sync | exercised | 5.1, 12.3 | S: 0 gaps in 4 h; sound within 20 ms; P: a 1 kHz tone keeps its pitch within 0.1 cent |
| AU-005 | Native DSP | exercised | 5.2 | S: loudness within 0.1 LU of EBU Tech 3341, true peak within +0.2 and -0.4 dB; judge Sound for the rest |
| AU-006 | FreeMix plugins through the in-tree plugin SDK | adapter | 5.2, 12.3 | S: a killed plugin costs its own effect only, 10 of 10; P: back within 5 s; latency made up to the sample |
| AU-007 | Audio follow/auto-mixing | exercised | 5.2 | S: sum of the shares 0 dB within 0.5 dB; judge Sound with four people |
| AU-008 | Monitoring and talkback | exercised | 5.3, 1.6; hardware talkback connectors are engineering work | S: 0 talkback on Program (below -90 dBFS); C: `/listen` within 250 ms; P: talkback within 150 ms; judge Sound for echo |
| AU-009 | Fader/controller feedback | exercised | 4 | P: feedback within 100 ms; no step above 1 dB while a fader moves |
| AU-010 | Recording audio flexibility | exercised | 5.1 | S: every track holds its own bus, 0 mixed; lengths equal to the sample |
| AU-011 | Application/system audio capture and virtual audio device | exercised | 5.4, 1.5, 1.6; signed drivers are engineering work | P: 0 gaps in 30 min; heard within 100 ms |
| OR-001 | Program recording | exercised | 1.8, 12.3 including all three editing profiles | S: 4 h without a skipped picture; file whole in two players; stop within 5 s |
| OR-002 | Two independent program recorders | exercised | 12.1, 12.2 | S: two recorders for 4 h; one failing leaves the other with 0 skipped |
| OR-003 | Fault-tolerant recording | exercised | 12.1 | P: at most 2 s lost at the end of each file in 20 of 20 power cuts; 0 acknowledged edits lost |
| OR-004 | MultiCorder/ISO | exercised | 8.6, including separate camera labels | S: all files start on the same frame, 0 drift after 4 h |
| OR-005 | Streaming destinations | exercised | 8.3, 7.3 | P: back within 10 s after 10 of 10 cuts; backup address in use within 10 s; 8 h on each service |
| OR-006 | Five simultaneous destinations and independent control | exercised | 8.3, 1.1 page 1 | S: 5 destinations; stop and start of each touches 0 frames of the others |
| OR-007 | Multi-bitrate/ABR | exercised | 2.5, 8.3; a low-latency ladder and DASH are engineering work | S: 0 errors of Apple's validator; rendition changes without a stop, 10 of 10 |
| OR-008 | Four physical external outputs through the FreeMix output SDK | adapter | 3.2, 3.3 | S: 4 connectors, own picture and sound, for 2 h; 0 repeated pictures with genlock |
| OR-009 | OMT/SRT outputs | exercised | 7.3, 8.2 | S: 4 outputs for 2 h, 0 skipped; alpha within 1 of 255 |
| OR-010 | Four virtual camera outputs and virtual audio | exercised | 5.4, 1.6; signed drivers are engineering work | S: 4 cameras at once in two other programs; 0 gaps in 30 min |
| OR-011 | Two fullscreen/display outputs | exercised | 6.1 | S: right picture on the right display after 10 of 10 replugs; P: within 5 s; 0 desktop pictures on air |
| OR-012 | Instant replay, up to eight cameras | adapter | 12.2 independent storage, eight cameras, four channels and sustained high rates | S: 8 cameras for 2 h, 0 lost pictures; angles within 1 frame; at 100 % 0 skipped or repeated |
| OR-013 | Replay playlists/highlights | adapter | 8.6 compare the full bin order and event speeds with an editing system | S: every edit on the same picture in the editing program, 0 off; 0 skipped while exporting |
| OR-014 | Replay multiview/quad view and controllers | exercised | 4, 1.1 page 14 | S: 4 angles within 1 frame of each other; judge Operator with a jog wheel |
| OR-015 | Playlist automation | exercised | 12.3, 4 | C: joined at most 0.20 s late; 200 of 200 items in 24 h in order |
| OR-016 | Direct network-source recording | adapter | 8.2, 8.6 | S: 0 changed bytes between the source's and the recorded packets |
| OR-017 | LiveLAN | exercised | 2.5, 7.4, 12.2; a protected transport is engineering work | S: delay 10 s, P: at most 15 s; reported bandwidth within 10 %; Program 0 skipped with full seats |
| RC-001 | Up to eight encrypted browser guests | adapter | 2.4, 7.1, 11; simulcast and a full rate for eight guest cameras are engineering work | S: 8 guests for 2 h; P: delay below 400 ms one way; back within 15 s; judge Security |
| RC-002 | Guest audio/return/talkback | exercised | 2.4, 5.3 | S: own voice below -60 dBFS in the return; judge Sound for echo |
| RC-003 | Guest manager and chat | exercised | 2.4; kept chat history is engineering work | S: 0 messages to the wrong person in 100; device state true, 10 of 10 |
| RC-004 | Keyboard and mouse shortcuts | exercised | 1.3 | S: 100 of 100 presses act once; 0 while typing in a field |
| RC-005 | MIDI, OSC, HID/controller and jog-shuttle input | exercised | 4, 1.10, 1.1 page 32 | S: every control of each profile; back within 5 s; 0 jumps of a level |
| RC-006 | Activators/tally feedback | exercised | 4, 7.4 including Linux lamp timing and reconnect | P: light within 100 ms; right again within 2 s after a cable is pulled |
| RC-007 | Web controller | exercised | 2.2, 11 | P: each action seen on the page within 500 ms; judges Operator and Security |
| RC-008 | HTTP/WebSocket API | exercised | 12.2 (scene `sockets`); otherwise engineering work (independent clients) | S: two clients by other authors, 0 lost events in 1 h, repeated keys act once |
| RC-009 | vMix API compatibility adapter | adapter | 8.1; 91 functions are refused | S: 100 % of the mapped functions act or refuse with a reason; judge Operator, who knows vMix |
| RC-010 | Macros and scripts | adapter | 1.1 page 35 | S: 0 steps out of order in 100 runs; stop within 1 s |
| RC-011 | Sandboxed scripting | exercised | 11 | judge Security; C: 0 failed checks in `wasm_spec.sh` |
| RC-012 | Project presets and bundles | exercised | 1.1 project picker, append and relink on a second machine | S: a bundle opens on another machine with 0 missing files; judge Operator for the picker |
| RC-013 | Import/export settings | exercised | 1.1 page 21 | S: 0 secrets in the file; the preview names every change |
| RC-014 | Tally and web monitor | exercised | 2.1, 7.4 | P: tally within 200 ms (median) and 1 s (worst); 0 wrong lights in 1 h |
| RC-015 | Statistics and alerts | adapter | 1.8, 1.1 page 34; compare the Linux DRM and hardware-job counters with the OS and verify macOS notifications | P: an alert within 5 s; 0 secrets in the bundle; numbers within 5 % of the system's own |
| RC-016 | Localized UI | exercised | 9, 1.1 | judges Language Spanish and Language Arabic: 0 open faults of meaning; 0 cut texts |
| RC-017 | Per-input programmable GO | exercised | 1.1 pages 11 and 27 including the GO preview and a held cue | S: the preview equals what then happens, 20 of 20 |
| RC-018 | Discoverable operator UI | adapter | 1.1, 2.2, 9 | S: 100 % of the controls have an explanation in each language; judges Screen reader and Operator |

---

# Contradictions found

An earlier version of this document listed 28 places where `gap` in `roadmap.toml` was behind the tree. The ledger was rewritten on 24 December (`40ec0db4`, `fb48288b`), and the words quoted there are gone from it. The last two, in GX-006 and RC-014, were corrected on 28 December 2026.

Three more, not in `roadmap.toml`:

- Studio's page Secondary Mixes moves the T-bars of mixes 1 to 16, Main included. Its action tests need no window; the offscreen AppKit board check is Mac-only and no run of it is recorded. The main mix also has one through a fader of a control surface (README, `tbar.EFFECT`), the page `/room`, vMix clients, agents and the remote CLI: `$R mix tbar-start 1 fade`, then `tbar-position 1 5000`, and `tbar-commit 1` or `tbar-cancel 1`. No physical fader was tried for it.
- `adapter_daemon.sh` proves that the AJA and Bluefish444 programs only shake hands and refuse with the word `driver`; the release leaves both out.
- `blood/tools/package/macos/layout.tsv` lists the other files besides the three that `studio-bundle` writes. `package.py app` adds them (step 2 of 1.9). Verify the signed AV worker can load the required libraries under the hardened runtime. The bundle does not include FFmpeg or grant a library validation exception.

# Not found

- An agreed limit for: the difference between Metal and CPU pictures; the delay of drawing, of the tally on a phone, and of a guest's round trip; the accuracy of the scopes; the "bounded loss" after a power cut. The index proposes numbers (P); nobody has confirmed them.
- A command that prints the `UID` of a Mac's sound output.
- How long a two-hour soak ran and with what verdict.

# Results of scripts that had none

An earlier version of this document listed 18 scripts without a recorded pass. Each ran on 24 December 2026, on development
builds of the tree of 17:16Z. "Runs" are those inside one call of the script.

| Script | Result | Runs |
|---|---|---|
| `adapter_daemon.sh` | pass | 1 |
| `daemon_crash.sh` | pass: 315 kills, 0 anomalies, 755 s; ready again after 0.57 s (median), 1.36 s (worst) | 1 |
| `web_presenter.sh` | pass: 21 checks; a turn is on the page after 223 ms at worst | 3 |
| `macro_safeguards.sh` | pass on a clean Debian 13. It failed once before on a sandbox whose LibreOffice no longer started at all | 3 |
| `social_feed.sh` | pass | 3 |
| `keys_x11.sh`, `keys_gnome.sh` | pass | 3 each |
| `portal_gnome.sh`, `portal_wlroots.sh` | pass | 1 each |
| `hls_player.sh` | pass: hls.js 1.7.5, both streams, 3 kills | 1 |
| `replay_edl.sh` | pass: 473 of 473 pictures, largest difference 17 of 255 | 1 |
| `replay_now.sh` | pass | 1 |
| `uvc_kernel.sh` | pass | 1 |
| `data_mysql.sh` | pass: MariaDB, MySQL 8.0 and 8.4 | 1 |
| `web_engines.sh` | pass in WebKitGTK 2.54.5, `web_guidance_more` among them (67 checks) | 1; `web_guidance_more` 3 |
| `package_linux.sh`, `install_smoke.sh` | pass | see "The release" below |
| `hui_reference.sh` | Both directions passed on macOS arm64 with Swift 6.4 on 27 December 2026 UTC. See 1.10. | 1 |

## The release

Built with `tools/package/build.sh` from the tree of 24 December, 19:45Z, on Debian 13 with Linux 7.0.0-44 and clang and lld 19.1.7.

| Script | Result | Runs |
|---|---|---|
| `package_linux.sh` | pass: 10 programs (`programs.tsv` now lists 11 for Linux), archive, `.deb`, `.rpm`, bill of materials | 1 |
| `rebuild_compare.sh` | pass: every program and every package again byte for byte, in another folder, with other caches, time zone and number of jobs | 1 |
| `oldest_kernel.sh` | pass: Linux 5.4, glibc 2.34, Intel Haswell; a processor without AVX2 is refused in words | 1 |
| `install_smoke.sh` | pass on Debian 13: install, start, upgrade, crash, doctor, removal and purge under systemd 257 | 3 |
| `systems_smoke.sh` | pass: Debian 12, Ubuntu 24.04, Fedora, Arch; Ubuntu 22.04 and a RHEL 9 system start every program; Debian 11 and Alpine are refused in words | 1 each |
| `agent_first_hour.sh` | pass: an agent with the archive and its guide alone installs, records and ends a show | 3 |
| `ubuntu_chromium.sh` | pass on Ubuntu 24.04 with the snap of Chromium 159. It ran a development build of 18:10Z | 3 |

The bytes depend on the version of LLVM and not on the machine. The compiler takes the newest LLVM of the system, whatever
`clang` means there: a system with versions 19 and 22 made other programs than one with 19 alone. With 22 hidden, all ten
programs came out the same on two providers, with Linux 6.18.57 and 7.0.0-44 and two different processors. `build.sh` now
refuses a system with two versions. Whoever checks a release compares `build-tools.tsv` first.
