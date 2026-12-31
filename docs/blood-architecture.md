# FreeMix in Blood: architecture of the present tree

This document describes how the code under `blood/` is built up: its packages, programs,
processes and rules. What the product shall do is in the [specification](spec/README.md).
What each feature has proven, and what it lacks, is in the
[ledger](../blood/roadmap.toml). Where this text and the ledger differ, the ledger counts.

| | |
|---|---|
| Language | Blood `0.0.28`, a pre-alpha compiler. This is the only place in this document that names the version |
| Wire protocol | 2.203 |
| Project and preset schema | 119 |
| Platform evidence | Linux x64 programs and targeted macOS arm64 checks. See the [test record](../blood/TEST-RUNS.md) |

---

## 1. Overview and status

FreeMix is written in Blood. The two capture helpers for macOS are Swift
(`blood/native/macos/`). The build, test and packaging scripts are shell and Python.

The protocol and the schema accept exactly their current version. Another version is
refused and never converted.

- `blood/pkgs/` holds 108 libraries and `_deps`, which anchors the locked dependencies.
- `blood/apps/` holds 41 programs. `blood/tools/package/programs.tsv` marks 14 of them for a
  Linux or macOS release. The others are probes, test programs, and adapters and helpers
  that are not shipped yet.
- `freemix-verify deps` reads all 150 program and library manifests, including `_deps`.

Platform evidence:

- On Apple M5, the Metal package passed native compositor tests, including pixel comparisons
  against the CPU. The Vulkan probe also passed [two shader comparisons on the
  M5 through MoltenVK](../blood/CERTIFICATION.md#vulkan-compute-probe) and matched the CPU
  on two-layer scenes. `freemix-gpu` draws such scenes in a process of its own under a test
  program; the daemon does not use it.
  The CPU draws every picture on air on Linux.
- The macOS arm64 checks include offscreen AppKit windows and VideoToolbox media trials.
  Full show and packaging checks remain open. Windows is untested.
- No person has used the windows of Studio.

[`CERTIFICATION.md`](../blood/CERTIFICATION.md) lists what only people and real devices can
prove. [`SECURITY_REVIEW.md`](../blood/SECURITY_REVIEW.md) lists every door, limit and
helper process.

---

## 2. How the code uses Blood

### 2.1 Services and layers

A Blood *service* names operations. A *layer* carries them out and declares what it
`needs`. A function that touches files, sockets, clocks or processes says so in its type.
The program chooses the layers once, near `main`; tests choose others. There is no mock
framework and no container for dependency injection.

The services that shape the design:

| Package | Service | Layers |
|---|---|---|
| `freemix.ingress` | `Authority`: `handshake`, `submit`, `snapshot`, `events_page` | `.Unavailable` by default; `.ControlLive`, `.ControlWith` and `.ControlDefault` come from `freemix.control` |
| `freemix.persistence` | `ProjectPersistence` | `.Disk` |
| `freemix.auth` | `AuthGate` | `.Memory`, `.MemoryWith`, `.Development`, `.Enforced` |
| `freemix.server` | `SessionServer`, `RolePolicy` | `.Memory`, `.Managed`; `.DenyAll`, `.Fixed`, `.Table` |
| `freemix.server` | `ShowHost`: multiview, replay, ISO recorders, grade previews, cameras | `.Unavailable` by default |
| `freemix.api` | `ControlApi`, `TokenAuthenticator` | `ControlApiLive`; `.DenyAll`, `.Fixed`, `.Memory` |
| `freemix.client` | `ClientTransport` | `.Memory`, `.AuthorityBridge`; `.Tcp` comes from `freemix.transport` |
| `freemix.live_source`, `freemix.live_sink` | `Sources`, `Sinks`, `RecordDesk` | `.Ffmpeg`, `.Live`, `.Live` and `.Off` |
| `freemix.live_video` | `Raster`, `Bands` | `.Cpu`, `.Parallel`, `.Accelerated`; `.Inline`, `.Pooled` |
| `freemix.process` | `Processes` | `.Posix`, `.Unavailable` |

`ShowHost` is one service for five desks on purpose. The compiler pays for each service
again in every function above it, so five services made the daemon's build larger.

Many services have an `.Off` or `.Unavailable` layer as their default. A part that is not
connected refuses by name; it does not pretend.

### 2.2 Models and property tests

- **Models** (`verify.Model`) try every state of a small, bounded model against a rule.
  31 packages have at least one, among them `freemix.command`, `freemix.engine`,
  `freemix.switcher`, `freemix.replay` and `freemix.plugins`. A model proves the model,
  not the code. Only the tests of `freemix.switcher` also show that a deliberately
  wrong implementation is caught (`ConformDrift`).
- **Property tests** (`verify.property`, `std.Tape`) draw inputs from a seed. They are
  samples and not proofs.
- **Real-program scripts** in `blood/tools/e2e/` start the built programs. Section 6 says
  how they are listed.

### 2.3 Types at the borders

- `freemix.types` has refined numbers: `Percent`, `BasisPoints`, `GainMilliDb`.
- `freemix.protocol` limits every line to 64 KiB, and also lists, fields and batches.
- States that must not mix are enum values: recorder, connection, title and replay states.
- Handles such as channels, tasks and file descriptors are linear. The compiler refuses
  code that forgets one or closes it twice.

### 2.4 Hot paths

An operation can move earlier in a frame only if it gives the same samples.
For example, a nearest-neighbour tile can select its input pixels before
decoding. A blur needs its neighbours first. A paused input still needs
its held picture. The [byte](../blood/pkgs/live_video/layer_parts.blood)
and [linear](../blood/pkgs/live_video/float.blood) paths share input
eligibility and the calculation of source columns.

A point key reads only the pixel under it. Spatial keys build a coverage
plane before applying spill and masks. The two renderers share the
[project settings](../blood/pkgs/live_video/scene.blood) and
[channel selection](../blood/pkgs/compositor/keying_fast.blood).
An eight-pixel erosion needs radii 1, 3 and 4 in succession. At each
step the three overlapping or touching windows cover exactly the
requested interval. The [reference tests](../blood/pkgs/compositor/pixels_fast_tests.blood)
check clipped edges, split bands and windows wider than the picture.

Sound channels sharing a device also share a [read clock](../blood/pkgs/types/audio_clock.blood).
Queue error changes the rate gradually. On a discontinuity the old
phase and rate correction expire together. A burst larger than the
buffer retains the newest samples within the target delay.

Many pixel and audio kernels use vector types and
`@budget(max_heap_allocs: 0)`. The compiler enforces the allocation
limit inside each marked kernel. Frame and queue storage have separate
bounds.

### 2.5 Threads

The compiler judges a worker by everything that its layer could reach. A worker that could
reach a device or a window is refused. Two rules follow in `freemixd`:

- Pictures of a linear or graded show are drawn in a *picture room*, a worker that `main`
  starts where only the compositor and the thread pool are at hand (`picture_room.blood`).
  It spreads the rows of a picture over that pool. All other pictures are drawn on the
  thread that runs the show.
- Most other workers start from one `fork` (`workers.blood`). More forks in the function
  that runs the show stop the build.

### 2.6 Linux on x86-64 and on arm64

The code calls the kernel with numbers. Those below differ between the two processors; the
choice is made while the program runs, by the processor that it runs on.

| What | x86-64 | arm64 | Where the tree chooses |
|---|---|---|---|
| `O_NOFOLLOW` | `0x20000` | `0x8000` | `std.os.o_nofollow()`: `linux_node_open` in `pkgs/devices` (cameras, GPIO chips), `pin_selected` in `apps/freemix-fx-host` |
| `O_DIRECTORY` | `0x10000` | `0x4000` | `std.os.o_directory()`: `apps/freemix-confine-probe` |
| `O_DIRECT` | `0x4000` | `0x10000` | Not used |
| Numbers of system calls | `openat` 257 | `openat` 56 | Pairs, x86-64 first, chosen by `std.os.host_cpu()`: `pkgs/confine`, `pkgs/devices/pipewire_sys.blood`, `apps/freemix-confine-probe` |
| Processor word of a seccomp filter | `0xc000003e` | `0xc00000b7` | `pkgs/confine/calls.blood` |
| `struct stat` | 144 bytes, mode at 24 | 128 bytes, mode at 16 | Nowhere: by hand only the size is read, at 48 on both (`pkgs/picture_ring`, `pkgs/devices/pipewire_sys.blood`) |
| `struct epoll_event` | 12 bytes | 16 bytes | Not used by hand |
| Memory page | 4 KiB | 4, 16 or 64 KiB | Nowhere: `freemix-browser` weighs pages in KiB, from `/proc/ID/status` |
| Structures of FFmpeg | read | not checked | `pkgs/av/ffi.blood` refuses the direct encoder on Linux arm64 |

The `ioctl` requests of V4L2, GPIO, raw MIDI and hidraw, the structures that go with them,
`struct statvfs`, the limits, the signals and the seals are the same on both. The values come from
the headers `asm/fcntl.h`, `asm/unistd.h`, `linux/audit.h` and `bits/struct_stat.h` of both processors.
Linux packages are built for x86-64 only; Linux arm64 is still untested as a release target.

---

## 3. Programs and processes

### 3.1 Programs

| Program | What it is |
|---|---|
| `freemixd` | The engine of one show: state, devices, mixing, pictures, recorders, streams, web pages |
| `freemix-cli` | Commands for a project on disk and for a running daemon; `mcp` and `code` for agents |
| `freemix-studio` | Native windows for macOS (AppKit) and a terminal mode |
| `freemix-capture-node` | Screen and sound of another session or machine |
| `freemix-desktop` | Screens, sound and system-wide keys of a Linux desktop |
| `freemix-browser` | Runs Chromium for one web page that is an input |
| `freemix-plugin-host`, `freemix-dsp-host` | Plugins, outside the daemon |
| `freemix-surface-streamdeck` | Holds one Stream Deck |
| `freemix-adapter-uvc` | One V4L2 capture device |
| `freemix-adapter-syphon` | A single named Metal texture peer on macOS. Requires a separately supplied Syphon framework. The device bridge still carries packed CPU pixels. |
| `freemix-adapter-decklink` | DeckLink through FFmpeg. Tried with a stand-in only |
| `freemix-adapter-aja`, `freemix-adapter-bluefish` | Places for adapters. They refuse, and no package holds them |
| `freemix-verify` | Checks the ledger, the dependencies and the translations |

A Linux package holds 11 of these and a macOS app 7; `programs.tsv` has the list.

### 3.2 Processes of a show

`freemixd` starts other programs and talks to them through pipes: FFmpeg and ffprobe to
decode and encode, LibreOffice and a PDF tool to draw slides, `freemix-browser` with
Chromium for pages, and the hosts and adapters above. Each gets a fixed environment without
access tokens, and all run under the account of the daemon. FFmpeg has no sandbox. Section 6
of the [security review](../blood/SECURITY_REVIEW.md) says what each program may reach.
`freemix.confine` takes rights away from a process on Linux, with Landlock and a filter of system
calls. The effects host, the scripts of Code Mode and, where the system forbids namespaces, the
slide converters run behind it.

Native plugins are trusted code. The process around them protects the show from a crash and
not from a hostile plugin.

These protocols are written in Blood and run inside the daemon: OMT with the VMX codec,
WebRTC for guests (ICE, DTLS, SRTP), RTMP ingest, and SIP. SRT and most other streams go
through FFmpeg.

For guest returns, `freemix.av` loads matching libavcodec and libavutil
libraries in the daemon. The RTC worker feeds stereo PCM to Opus in 20 ms
blocks. An opt-in worker encodes same-size I420 pictures as VP8, with at
most two outstanding pictures per encoder. The service keeps encoding
outside the queue lock and discards late results from closed sessions.
Incoming guest media still goes to child processes. See
[media compatibility](../blood/MEDIA.md#guest-return-encoders) for the
supported library versions, process fallback and crash implications.

### 3.3 Pictures

- The default path is 8-bit RGBA. `--linear-video` asks for linear light in floating point.
  Each path has a CPU renderer. Both consume the same project geometry.
- On a Mac, `freemixd` can select `freemix.metal` with native media. The compositor
  passed native tests on an Apple M5. A full Mac show still needs verification.
- `freemix-gpu-probe` compares the Vulkan compositor against CPU output. The separate
  `freemix-gpu` process accepts a limited two-layer RGBA scene from a test rig. On
  Linux the rig shares picture buffers with the worker; on macOS it copies pixels
  through pipes. The daemon does not dispatch live frames to this worker yet.
  See [the hardware checks](../blood/CERTIFICATION.md#isolated-vulkan-helper).
- `freemix.gpu` is a simulated device from an earlier design. No program uses it.

### 3.4 Operators and agents

- **Web pages** are HTML and JavaScript that `freemixd` serves (`freemix.gateway`).
  `/clocks` (clocks and a scoreboard) and `/guests` (the lobby) are written by the
  server and do not tick in the browser. `/clocks` asks again twice a second and
  `/guests` once. Browsers of one role share what was read for up to 250 ms, so
  `/clocks` can be up to 0.75 s behind the show and `/guests` up to 1.25 s, plus the
  network. Nobody should count an air time off them. A press on one of these two pages
  ends the sharing, so its effect is on the next answer once the show has confirmed it. A change from the API, the
  control room, the mixer page or Studio does not. That is safe: each press is checked
  against the show as it is then, and one from an old page is refused.
- **Studio** keeps its state in packages without a toolkit: `freemix.ui` for gates and
  drafts, `freemix.studio_admin` for the control session, `freemix.studio` for starting and
  watching a daemon. `freemix.desktop` holds the windows.
- **Agents** use `freemix-cli mcp`, which offers two tools. `search` finds methods.
  `execute` runs a small program that calls them (Code Mode). Agents are read-only until
  the launch names a project and grants. A program cannot resume after a restart.
- **vMix clients** can use the vMix HTTP and TCP doors. The TCP door listens on the
  machine itself only and asks for no token.
  A graphics or admin identity can pause and resume a data mapping, or use
  Auto Next on the persistent listener. FreeMix advances one row every five
  seconds, following the mapping's end-of-table policy. A pause suspends the
  timer. A manual row change, replaced source, lock or rejected write stops
  it. Use the mapping ID when several titles share one source.
  A non-web operator or admin can disable and restore the keyboard or mouse
  for a live browser input approved for interaction at launch. Reloading a
  page preserves these restrictions. Starting the daemon anew clears them.
  `ReplaySetAudioSource` takes a camera number from the current one-based
  replay source list. FreeMix also accepts `Follow` to restore the sound of
  each channel's own angle. One replay desk order changes both channels
  while preserving their gain and speed settings. The replay deck file
  retains this choice.

---

## 4. Packages and dependency layers

`freemix-verify deps` puts every package in one tier and refuses a dependency that the
table does not allow. It also refuses cycles. The rule is in
`blood/apps/freemix-verify/packages.blood`.

| Tier | Packages (`freemix.` left out) | May use |
|---|---|---|
| Foundation | types, caps, capabilities, command, model, protocol, ingress, observability, plugin_api, graph, catalog, install, wasm, clock, color | Foundation |
| Media | audio, true_peak, video, scheduler, frame, playback, compositor, timecode_ltc | Foundation, Media |
| Gpu | gpu, metal, vulkan | Foundation, Media, Gpu |
| Io | io, adapter, network, sip, codec, devices, process, confine, discovery, routing, live_source, sound_port | Foundation, Media, Io |
| Feature | animation, automation, data, guest, plugins, preset, ptz, record, replay, script, social, streamdeck, switcher, telestrator, titles, virtualset | Foundation, Media, Feature |
| Sim | sim | types and caps only |
| Client | client | Foundation |
| Service | api, auth, browser, capture_node, catalog_files, control, daemon_arguments, daemon_journal, daemon_statistics, engine, gateway, guest_media, host, integration, live_audio, live_replay, live_sink, live_video, live_web, local_identity, persistence, presentations, presenter, raw_midi, render, replay_io, server, session_io, telestrator_web, transport, vetting, web_access | Everything but Ui |
| Ui | ui, webui, studio, studio_admin, desktop | Foundation, Client, Ui, and color, titles, automation, preset |
| App | the programs | Everything but other programs |

Three exceptions are named in that file. The gateway may use `ui` and `webui`,
`studio_admin` may use `transport`, and `desktop` may use `api`. `freemix-rejoin-probe`, which
uses the code of Studio, is a second program of Studio's package.

No program uses `capabilities`, `daemon_journal`, `frame`, `gpu`, `graph`, `host` or
`scheduler`. Only probes use `sound_port` and `vulkan`. `integration` holds
tests. Having such a package is no evidence for a feature.

Rules that hold the control part together:

1. **The state of a show is apart from its running.** `ShowState` is the durable state.
   Clocks, transitions and pending work live in `EngineRuntime` and do not advance the
   revision.
2. **One writer.** `freemix.control` holds the state. Everything that wants a change goes
   through `Authority`. `freemix.server`, `freemix.api` and `freemix.client` do not know
   the engine.
3. **`freemix.sim` stands alone.** It makes pictures, sound and faults for tests and for
   `--sim`.

---

## 5. Main flows

### 5.1 A command

1. A client sends a line of JSON with an `id`, an idempotency key and, if it wants, the
   revision it expects.
2. `freemix.session_io` and `freemix.server` limit and check the line. `freemix.control`
   asks `AuthGate` whether the role may do it.
3. The engine prepares the change on a draft. A repeated key gets its first receipt.
4. The change and its receipt are appended to the journal.
5. Only then the draft becomes the state, and the events go out as one durable batch.

On a slow disk the answer comes later and the show goes on. A session gets it as a
message. A vMix client waits for it on its connection, and its next function waits
behind it. The control-room page asks again and says which press waits; until then its
next press is refused, so presses cannot pass each other. If the daemon cannot tell
whether the append reached the disk, or no answer came within 10 seconds, it answers
that the outcome is unknown. A vMix function that was sent goes on to its end also when
its client has gone. At most 64 commands wait, and vMix and OSC senders can take 48 of
these places. The vMix functions of one press of a console key go one after the other
and get one answer, within 4 seconds, because Studio and `freemix-cli keymap press` wait
5 seconds. If some of them were not sent, or have an unknown outcome, the answer counts
these and those that were carried out. The next such press of that session waits behind
it. Other commands of the session do not: Studio and the command line send one thing at
a time. A take that waited, whoever pressed it, goes on air only if Preview is still the
one of its press, with the sender's own changes; otherwise it is refused with
`preview_changed`. Calls of one sender that wait together are one row: a take is for the
Preview that the earlier ones choose. One sender is one console session, one vMix TCP
connection, or one bearer token of the vMix HTTP address. An immediate take with no
target takes what is there. If a vMix function names an input on a secondary mix with
Preview, the take checks that selection even when the call began at once. A direct cut
that restores Preview also checks the revision at each step. Takes inside a shortcut,
a cue or a script are not compared. When
the daemon stops, waiting vMix clients are told what is known by then; what they had
sent is still saved. An order of the web room to a T-bar carries the revisions that began
that T-bar and, for a movement, moved it last. They are compared when the order is carried
out, behind everything that lay before it: `tbar_replaced` means that another T-bar is
held there, `tbar_moved` that somebody else moved this one. A checkpoint rewrites `project.json` and shortens the journal, by
default after 30 changes or 10 seconds.

`ServerMessage` has no variant for the result of a command. The result travels in an
envelope of its own, `{"kind":"command_result","result":...}`.

A client that comes back names the last revision it has. The daemon keeps the last 512
batches in memory by default. When the gap is larger, or the show is another one, the
client gets a whole snapshot.

### 5.2 A project on disk

A `.freemix` project is a directory:

```text
show.freemix/
  project.json          the saved state, schema 119
  journal/journal.log   changes and receipts since then
  autosave/  assets/  titles/
```

At start the journal is replayed over `project.json`. An action that cannot be repeated,
such as a Cut, leaves a receipt and is not done again. `freemix-cli` uses the same code on
a project that no daemon holds.

`assets/social/desk.private` is what the social desk keeps between runs: its messages, what
is on air and who is blocked. It is text, one entry to a line, with names and identifiers in
hexadecimal. A blocked author has up to two lines:

```text
author <platform> <source> <author> <name>        only if the name is known
blocked-author <platform> <source> <author>
```

Unblock people on the page `/social`; that removes both lines. By hand it takes a stopped
daemon, and **both** lines must go. FreeMix never writes the first without the second, so a
name without its block counts as a block whose line was lost: the next start blocks that
author again, says so on the page and writes the line back. Keep the line break at the end
of the file, without which it counts as cut off, and its mode 600.

The first line is `freemix-social 1 <lines> <sha256>`: how many lines follow, and the SHA-256
of all that follows its line break. After an edit by hand, or if the file was damaged, they no
longer fit. The list loads all the same, for the blocks that are left are better than none. A
line `changed <lines> <lines there should be>` then stands behind the first one, and every start
warns on the page and in the log until somebody confirms the blocked authors there.

`freemix-social 1` alone is a good first line too and stays one: whoever writes a list by hand
need not count, and refusing it would unblock everybody on the lists of before. Nothing is
checked then. So the count is no protection: whoever can write this file, which takes the
account FreeMix runs in, can delete their own lines, write the short first line and be
unblocked without a word.

A FreeMix from before this line sets such a list aside and blocks nobody on it. Before you go
back to one, stop the daemon, make the first line `freemix-social 1` and delete a line
`changed`. A release that does not know the `author` lines either needs them deleted too.

A file that does not read, or on which its checker fails twice although an empty list passes,
is set aside as `desk.damaged`. In the second case the name says too much, for nobody has found
a fault in the file: leave it as it is. Each start tries it again; once it reads, or was
repaired there, its blocks join the list in use and it is called `desk.taken-in`.

Out of a file that does not read the same start still takes everybody of whom a whole line
tells, by either of the two lines above. Not its messages. The page says how many, and warns
like for a changed list until somebody confirms it. A last line without its line break does not
count, for it can read as another person. The file is called `desk.taken-in` then too, and no
start looks at it again, or whoever is unblocked would be blocked at every start. To take in the
rest, stop the daemon, repair the file and call it `desk.damaged`. If no line tells of anybody,
it stays `desk.damaged` and nobody on it is blocked.

If the folder has pictures (`<key>.png`) and no list, the list was lost or moved away. The new
one gets the line `changed 0 0`, and every start warns until somebody confirms it.

### 5.3 A tick of the show

One thread, the *show thread*, advances the show at the rate of its clock. It takes the
newest pictures of the sources, runs due scripts, cues and triggers, gets the pictures
drawn (section 2.5), mixes the sound and hands both to the outputs. One tick may run at most
64 script actions and 32 automation actions.

Slow work has workers of its own: images, titles, LUTs, grade previews, imports, replay
files, and the files of recordings. For recordings one worker reads the pipes of all their
encoders (`record_pipe.blood`), cuts FFmpeg's output into whole fragments and hands them to
four disk workers (`record_desk.blood`). The show thread only asks how far they are. A disk
that falls more than 10 seconds or 128 MiB behind (up to 512 MiB for the codecs of a `.mov`)
loses whole fragments, and the manifest says so.

The replay worker takes the pictures of all replay cameras from one queue and a writer flushes them. Each
`--replay-camera-dir` has two threads of its own, at most 16 (`camera_lanes.blood`): the worker hands one whole
picture over and goes on, so a disk that is slow or hangs keeps only its own camera from being recorded. Its next
pictures wait in the queue (60, and of the memory only its share) and are lost when that is full. What a deck, a monitor or an
export reads from such a folder is waited for up to 400 ms a call. While the worker keeps up it may read as much as it
likes. It is behind when a moving deck is two ticks late, when a picture that nothing else holds up has waited 100 ms, or
when another camera's queue is half full. From then on its waiting counts: up to 400 ms in a second for each folder, and
only 25 ms for all folders together while such a queue is half full. After that such reads fail until the next second: the
deck keeps its last picture and is silent. So a slow disk under one deck costs the other some pictures at most. A call that nobody waited for to the end is not waited for again: the folder is refused
to all others until that call is back. A folder counts as hanging after 3 s, or after 400 ms with its camera's queue
half full. The price: a deck cued on a disk that begins to hang can hold up the other deck once for about 0.3 s.
These threads are outside of the scope that holds the project: at the end the project closes
first, the calls still on their way get 5 s, and then the daemon ends without them. Cameras without a folder of their
own share `--replay-dir` with the library. If that disk hangs, all of them stop.

One journal worker handles normal appends and checkpoints. The show can keep
rendering the last committed state while a draft awaits its receipt. A writer
job can include up to four commands, each written and synced separately.
Recovery after a failed write, imports and the final save at shutdown can
still wait for disk on the show thread.

### 5.4 Simulated and real

`freemixd serve SHOW --sim` makes its own pictures and sound and opens no device.
`--native-media` connects real inputs and outputs. Files, devices and addresses in a
project open only when the launch or an admission during the show allows them.

| Concern | In tests or with `--sim` | In a real show |
|---|---|---|
| Sources | `freemix.sim` | `Sources.Ffmpeg`, adapters, network code in Blood |
| Files | `std.sys.MemFs` | The file system |
| Compositing | CPU | CPU; `freemix.metal` on a Mac, where no full show has run |
| Client and server | `ClientTransport.AuthorityBridge`, no socket | TCP, HTTP, WebSocket |
| Clock | Clocks moved by hand | The clock of the system |

---

## 6. Checks

The commands are in [`blood/README.md`](../blood/README.md) and in the repository's
[`AGENTS.md`](../AGENTS.md). In short:

- `blood check` type-checks all code of a package. `blood test` runs its tests. Both are
  needed: `check` finds faults in code that no test calls.
- `freemix-verify check` compares the feature list, the ledger and `coverage.md`.
  `freemix-verify deps` checks section 4. `freemix-verify run` runs the evidence of a row.
- `blood/tools/e2e/MANIFEST.tsv` lists the real-program scripts with the programs and time
  each needs.
- `blood/tools/e2e/quality.sh` compares formatter and linter findings with a baseline.
- `blood/tools/e2e/mem_daemon.sh` builds the daemon under a memory limit of 11,264 MiB. The
  last recorded peak is 9,488 MiB.

**CI.** `blood/tools/ci/fmci` builds and tests a change on rented Linux machines.
`.github/workflows/blood.yml` calls it for changes under `blood/`. It needs a secret and
has not been proven on GitHub. One run of `fmci` was green, in 18:56; the target is 15
minutes. `.github/workflows/tools.yml` needs no secret: it runs the tests of the CI tools
and fails if a Rust file comes back.

**Progress.** [The ledger](../blood/roadmap.toml) covers 106 original requirements
and 11 live visual extensions. The [generated matrix](../blood/coverage.md)
gives current counts for each level of evidence.
From `blood/`, run `freemix-verify climb .. > dist/climb.html` to compare
evidence across revisions. `exercised` means a test or script ran the code. Check each
row's remaining gap before making a release claim.

**WebAssembly.** `freemix.webui` can be built as a module for a browser
([`blood/README.md`](../blood/README.md)). No page that `freemixd` serves loads the module. The
live tally page takes its HTML and script text from the same package.
This is apart from `freemix.wasm`, an interpreter that runs the scripts of a show.

---

## 7. Limits and integration checks

### 7.1 Known faults

This list starts from the review of `4ed56e06`. The 8-bit Fade to Black
direction has since been corrected.

- Colour is still half a pixel off in a few pictures. OMT video averages each pair of pixels
  and gives its colour to both, as the reference codec libvmx does. The pictures of guests
  do the same with blocks of four, as browsers do, except the VideoToolbox return. A camera
  that FFmpeg opens as an input device does not say what it sends, so nothing is assumed.
  A played file of 8-bit 4:2:2 (XDCAM HD422, DVCPRO50, our own `mpeg2-422`) that fits the
  show without scaling is off too: moving its chroma would take 2.3 ms of processor time a
  picture. So is a 4:2:0 file of odd width that needs no scaling, and H.264 from an RTSP camera
  or a web address other than HLS: those are read as centred, as Motion JPEG cameras are,
  because the codec shows only when the filters are set. Recordings from before the
  correction are centred without saying so and play half a pixel early; `MEDIA.md` has the
  command that labels them. Recordings, streams, HLS, SRT and RTMP inputs, all other
  played files, device bridges and their adapters are sited where their
  standards say, except a stream that is marked as rotated: FFmpeg turns it before our
  filters, which cannot tell, so its colour lies one pixel early after a half turn, and
  half a pixel early and half a pixel up or down after a quarter turn. The siting is written
  into H.265, and into Matroska files by FFmpeg 9.1 but not by 5.1 to 8.0; H.264 without it means left, which is what is written.
- A stalled journal previously left a 315 ms gap between pictures. Two later
  [slow-disk runs](../blood/TEST-RUNS.md#live-behavior) had no late or skipped
  frames. The vMix listeners, the vMix functions of console keys, the
  control-room page and OSC come back for a late answer. The other web pages, the
  HTTP API and the web telestrator wait at most 100 ms and then say that the
  outcome is unknown; an API client that sent an `idempotency_key` repeats the
  request for the answer. A control surface has no words: it counts such a press
  as unknown and shows the state on its lamps. Confirm control latency and the fallback after a writer exits on a
  production system. See OR-003 and RC-012 in the [coverage matrix](../blood/coverage.md).
- A local command that opens a project for the first time, or after someone else has changed it,
  starts a child that reads it first. That takes several times as long as the reading itself.
- The smallest show falls behind when other work loads the machine.

### 7.2 Security

Blood's `tls` and `http` packages call themselves unaudited and pre-alpha. The DTLS, SRTP
and SIP code in this tree was not audited either. Do not put the daemon on the open
internet.

The daemon makes its own access tokens when none are given, and it refuses the old example
tokens. The open findings are in [`SECURITY_REVIEW.md`](../blood/SECURITY_REVIEW.md).

### 7.3 Integration checks

- Check the bounds on receipts (1,024), history (100), inputs (256) and queued overlays
  (64). A slow reader needs an explicit drop or resync policy. Pictures, levels and
  health have their own clocks and must never advance the durable revision.
- Track preparation, scheduling and realization, failure or supersession per domain.
  Persist a mutation and its receipt before publishing it. Send the result before its
  events. Check line framing at 65,536 bytes, rejection of CR and decoder reset after
  overflow. The client answers `Heartbeat` with `HeartbeatAcknowledgement`.
- Keep `freemix.sim` independent of engine, persistence, protocol and server. Use the VM
  for deterministic task and simulated clock tests. A zero-capacity channel is unbounded;
  close queues before joining workers and avoid blocking sends during shutdown.
- Verify replay event and reel persistence across restart, controller bindings, third-party
  audio plug-in loading, capture format enumeration and continuous streaming separately.
  A batch media job cannot establish continuous delivery. For data, social and preset
  adapters, trace a mapped value through to the actual title, colour or automation target.

### 7.4 Repository hygiene

- `freemix-verify` reads `blood/features.toml`. Keep capability grants on workspace
  dependencies that wrap HTTP as well as on the external dependency: check the root
  authority for Clock, Fs, Net, Process, Random and Scheduler.
- `blood/.gitignore` ignores `.blood/`, `*.wasm`, `*.o`, `*.dll`, `*.exe`. `.blood/` is a
  local compiler store/package-mount cache: never commit it, especially an untrusted store
  (security boundary per Blood docs). Keep `pkgs/_deps` committed — it anchors
  `package.lock` and workspace grants.
