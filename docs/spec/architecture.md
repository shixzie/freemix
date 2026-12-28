# System architecture

[Specification index](README.md)

Last updated: 2026-12-26

This document gives the design that FreeMix shall have. Section 7.1 lists where the
present tree differs.

## 1. Process model

FreeMix uses one authoritative engine process per production.

| Process | Owns | Must not own |
|---|---|---|
| `freemixd` | Devices, clocks, routing, audio, recorders, streams, replay, web pages, durable production state | Operator window state |
| `freemix-gpu` (not connected yet) | The Vulkan device and all drawing for one show | Project state, devices, outputs |
| `freemix-studio` | Native windows, panel layout, selection, drafts, local key handling, preview presentation | Source devices or authoritative state |
| Web pages, served by `freemixd` | Browser layout, commands of the user's role, previews | Production media |
| `freemix-plugin-host` | The life of a native plugin | Global project state |
| `freemix-dsp-host` | Real-time audio plugins with a deadline | Device/project authority |
| `freemix-adapter-*` | One capture or output device | Project state |
| `freemix-browser` | One web page used as an input | Project state |
| FFmpeg, LibreOffice | Decoding, encoding, drawing slides | Anything of the show's state |
| `freemix-capture-node` | Screen, window and sound of another user session or machine | Authoritative project state or final composition |
| `freemix-cli` | Administrative and automation commands; the MCP server for agents | Long-lived state |

The studio launches and supervises `freemixd` in all-in-one mode. The engine may
instead run as an OS service. Only one engine instance can claim a
device unless an adapter explicitly supports sharing.

The capture node is a trusted helper in a user's session. It pairs with the engine
by a code that both sides show, sends timed media over TLS 1.3, and reports the
extra clock and latency boundary. It runs on Linux with X11 screens today.
This is required for macOS privacy controls, Windows session isolation, and
Linux desktop portals when a system service cannot capture the logged-in
session directly.

## 2. Control plane and media plane

```mermaid
flowchart TB
    Clients["Studio / Web / CLI / agents / controllers"] -->|"typed commands"| Control["Control service"]
    Control -->|"validate + append"| State["Authoritative state machine"]
    State -->|"desired graph revision"| Compiler["Graph compiler"]
    Compiler -->|"immutable execution plan"| Runtime["Real-time graph runtime"]
    Runtime --> GPU["Renderer process (freemix-gpu)"]
    Runtime --> Audio["Audio mixer / DSP"]
    Runtime --> IO["Sources and sinks"]
    Runtime -->|"observed health + telemetry"| Telemetry["Ephemeral telemetry"]
    State -->|"ordered state events"| Clients
    Telemetry --> Clients
```

The control plane may allocate and perform storage I/O. The media plane shall use
preallocated pools, bounded queues, dedicated workers and plans that do not change.
The control plane must not make the media plane wait. The UI never calls a device SDK directly.

## 3. State model

State is separated into:

- **Project state:** durable input definitions, scenes, routes, buses,
  shortcuts, titles, outputs, and settings.
- **Desired runtime state:** playing, recording, streaming, program/preview,
  overlay state, requested device format.
- **Observed runtime state:** device connection, negotiated format, timestamp
  quality, queue depth, drops, errors, encoder and disk health.
- **Client state:** panel arrangement, selection, filters, focus, drafts, and
  local preview subscriptions.

The engine is a single writer. Each accepted command advances a `u64` revision
and emits ordered state events. High-rate meters, thumbnails, clocks, and
statistics are lossy ephemeral streams and do not advance the durable revision.
Coalescible intents such as an in-progress fader or PTZ drag update observed
live parameters but advance the durable revision only when committed.

Commands that alter several related values are one transaction. Switching
Program, applying audio-follow-video, and firing transition triggers must be
committed as one logical action even though the graph realizes them at a later
frame boundary.

### 3.1 Accepted and realized state

Configuration is tracked by `state_epoch`, durable `revision`, and runtime
`generation`. A command may progress through:

```text
accepted -> preparing -> scheduled -> realized
                    \-> failed
           \-> superseded
```

- `accepted` means validation and the required durable write succeeded.
- `preparing` warms devices, codecs, shaders, and resources.
- `scheduled` names affected clock domains and their target boundaries.
- `realized` reports the generation active in each required domain.
- `failed` reports whether desired state was rolled back, retained for retry,
  or realized through a declared fallback.
- `superseded` means a later accepted command made realization unnecessary.

Clients display desired and observed state separately until all required
domains realize the generation. A plan spanning independent video outputs and
audio clocks uses bounded two-phase activation: prepare everything, schedule
each domain at its next compatible boundary, then publish aggregate
realization. There is no assumed universal A/V boundary.

## 4. Project storage

A project is a directory or portable bundle:

```text
show.freemix/
  project.json             # versioned declarative manifest
  journal/journal.log      # checksummed changes and receipts
  autosave/                # earlier saved states
  assets/                  # media in the bundle, LUTs, title templates
  titles/                  # title designs
```

External media references store a stable asset ID, original URI, relative path
when possible, content hash, size, and optional proxy. Loading validates before
mutating the active session. Save uses a new manifest plus atomic rename.
Compaction replaces the journal only after the new manifest is durable.

Only replayable declarative mutations enter the recovery journal. Edge-triggered
live actions—Cut, fire stinger, snapshot, replay take, start/stop record, and
start/stop stream—write action receipts and idempotency results, not commands to
re-execute. Persistent desired states such as “service policy wants Output A
running” are separate fields with explicit restart policy. Recovery restores
configuration, reconciles safe desired states, and never repeats an irreversible
action merely because its acknowledgement was lost.

A show runs at 12 to 240 pictures a second. A project file may hold 1 to 240. Below 12 it
does not start with native media. The sound of one picture must fit one block of 4,096
samples at 48 kHz, so a simulated show has no sound below 11.72 pictures a second.
A starter is made at 12 to 240 only. A copy, or a show from a template, keeps the
rate of its source, also a lower one.

The project file is at schema 119. During current development, loading accepts the
exact current schema only.
Breaking schema changes replace the contract and its current-state coverage in
place; old-version loading is outside this development contract.

## 5. Graph model

The editable graph contains typed nodes and ports:

- sources: video, audio, timed metadata, control data;
- transforms: decode, rate/size/color conversion, delay, effects, keying;
- composition: layer, overlay, mix, transition, multiview;
- audio: channel map, delay, DSP, fader, bus, meter;
- sinks: display, hardware, encoder, muxer, network, preview, recorder; and
- side channels: tally, timecode, captions, health.

Graph compilation:

1. Validate IDs, ports, cycles, and requested capabilities.
2. Propagate format and clock constraints backward from outputs.
3. Select source modes and shared conversion nodes.
4. Select where each picture lives: main memory, GPU memory or a shared surface.
5. Deduplicate common decode, scale, color, and composite work.
6. Allocate bounded pools and queues from a declared budget.
7. Produce an immutable execution plan and a human-readable decision report.
8. Warm codecs and GPU pipelines.
9. Schedule the new generation at compatible boundaries for every affected
   clock/output domain.
10. Retire the old plan after its frames and GPU fences complete.

Cycles are rejected except explicit delay/feedback nodes. Outputs cannot
silently refer to themselves.

## 6. Clocking and synchronization

Every media item carries:

- source timestamp and original timebase;
- normalized presentation timestamp and duration;
- clock-domain ID;
- sequence number;
- discontinuity and corruption flags;
- optional timecode and capture timestamp.

Supported clock masters are monotonic free-run, audio device, capture device,
PTP, and external reference/genlock adapters. The scheduler maps all source
domains into the selected output timeline.

Audio remains continuous. Small drift is corrected through adaptive resampling;
large discontinuities reset the affected synchronizer with a measured event.
Video policy is configurable per input: nearest frame, drop late, duplicate
last, or frame blend/interpolate through an optional effect. Synchronization
error and correction rate are visible.

## 7. Threading model

- Only the renderer process submits GPU work.
- Each low-latency audio device has a real-time callback connected to a
  precomputed audio plan.
- Capture callbacks perform minimal ownership transfer into bounded queues.
- Decode and encode run in processes or workers of their own.
- Mux, recorder, replay index, and disk flush have bounded dedicated workers.
- Control, discovery, saving, telemetry and network control run apart from the media
  work, with deadlines.

No hot-path component may create an unbounded task, channel, frame queue, or
cache. Each overflow policy is declared in the graph plan and counted.

### 7.1 Where the present tree differs

- **The renderer is inside the daemon.** `freemixd` draws on the CPU on Linux.
  `freemix-gpu` exists and matched the CPU on an Apple M5, but only a test program
  starts it ([gpu-and-rendering.md](gpu-and-rendering.md)).
- **Some callers wait on the show's thread for the journal.** The journal itself is
  written by a worker. A disk that stalls for seconds can still hold the picture.
  Recordings are written by disk workers of their own.
- **There is no graph compiler in the daemon that chooses GPU memory or shared
  surfaces.** Pictures are copied through main memory.
- **Workers draw rows of a picture in parallel.** They may touch pixels only. The
  effects system of Blood refuses a worker that could reach a device or a window.
- **Browser pages are HTML with JavaScript**, served by `freemixd`. `freemix.webui`
  is a model of a web client in WebAssembly. No page loads that module; the live tally
  page takes its markup and script from the package.
- **Studio is AppKit on macOS.** Its state is in packages without a toolkit:
  `freemix.ui` for gates and drafts, `freemix.studio_admin` for sessions with the
  daemon, `freemix.studio` for starting and watching the daemon. `freemix.desktop`
  holds the windows. There is no Studio window for Linux or Windows.

Package boundaries, effects and grants are described in
[Blood architecture](../blood-architecture.md).

## 8. Failure boundaries

| Failure | Required behavior |
|---|---|
| UI/client crash | Engine and all active outputs continue |
| Input loss | Hold/fallback slate according to policy; preserve routing; retry with backoff |
| Encoder failure | Other outputs continue; affected sink restarts or fails visibly |
| Disk slow/full | Warn before exhaustion; split/finalize safely; stop only affected recorders |
| GPU device or renderer loss | Go on with the CPU renderer or hold the picture, restart the renderer once, preserve audio if possible |
| Native plugin crash | Host restarts; graph substitutes bypass/fallback; engine survives |
| Network control loss | No implicit state change; client resumes events from revision |
| Corrupt project | Refuse transactional load; keep current production unchanged |

## 9. Capability model

A capability record includes a stable key, provider, version, limits, supported
formats, memory domains, latency modes, exclusivity, and health. Project
requirements are matched before activation.

Example keys:

```text
gpu.compositor.vulkan
gpu.interop.dmabuf
codec.h264.decode.nvdec
codec.h265.encode.videotoolbox
capture.decklink.sdi
output.decklink.key_fill
clock.ptp
```

The UI shall decide by capabilities and not by the name of the system. A missing
adapter is a normal state with a reason. The names above are examples of the form;
they are not a list of what exists.
