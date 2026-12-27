# Product scope

[Specification index](README.md)

Last updated: 2026-12-26

This document says what FreeMix is for and what it must do. It does not say what
works today. That is in the [roadmap ledger](../../blood/roadmap.toml), row by
row. Linux x64 is the only system on which FreeMix has been built and tested.

## 1. Users

| Persona | Primary needs |
|---|---|
| Technical director | Fast preview/program switching, transitions, overlays, confidence monitoring, undo, hardware controls |
| Audio operator | Low-latency buses, PFL/solo, metering, plugins, channel mapping, talkback, loudness control |
| Replay operator | Continuous ISO capture, marks, angle selection, jog/shuttle, playlists, highlights |
| Graphics operator | Titles, scoreboards, tickers, data binding, safe areas, keyed outputs |
| Remote producer | Secure control, multiview previews, chat, guest management, health telemetry |
| Solo creator | One-app setup, sensible defaults, scene/layer composition, streaming and recording |
| Integrator | Stable API, tally/activators, MIDI/OSC/GPIO, plugins, project templates, observability |
| Administrator | Headless operation, updates, certificates, user roles, audit trail, recovery |

## 2. Supported production classes

- Single-camera presenter, podcast, lecture, worship, and webinar.
- Multi-camera studio or outside-broadcast production.
- Sports production with ISO recording and slow-motion replay.
- Esports production with screen capture, data graphics, remote casters, and
  multiple delivery outputs.
- Remote and hybrid contribution with guest return video, mix-minus audio,
  talkback, and tally.
- Venue presentation with independent clean/program/confidence feeds.
- Vertical, square, portrait, and conventional broadcast canvases.

## 3. Deployment requirements

### 3.1 Native all-in-one

The studio app shall start a supervised engine child process, sign in through a
local credential made for that start, and present one operator interface. The
project shall remain on air if the studio restarts.

Studio is a macOS program today. Its windows passed offscreen tests on a Mac, and no
person has used one. On Linux the start, the crash and the return were tested
without a window.

### 3.2 Headless engine

The engine shall run as a console process or OS service. It shall expose
health/readiness, the control API, remote previews, metrics, and optional browser
control. It must
not require a logged-in graphical session except for OS APIs that explicitly
need one, such as desktop capture.

### 3.3 Remote client

Native and web clients shall discover or connect to an engine, authenticate,
download a snapshot limited to their role, subscribe to events, and request only
the preview feeds currently visible.

### 3.5 Agents

AI agents are clients like any other. They connect through the Model Context
Protocol (`freemix-cli mcp`), which offers two tools: `search` finds the
operations, and `execute` runs a short program that calls them. An agent has the
role of the token it was given and must not gain more by using this path.

### 3.4 Distributed contribution

Companion capture nodes may publish camera, screen, or audio sources to an
engine. The authoritative switch/composite graph remains on one engine during
the initial parity program. Node clock offset, jitter, and link health are
visible to the operator.

## 4. Compatibility baseline

The reference target is the public vMix 29 Pro/Max feature surface, including
companion workflows such as vMix Call, Zoom integration, Desktop Capture, and
vMix Social. FreeMix does not reproduce vMix edition limits: supported features
are enabled by installed capabilities and product policy, not arbitrary input
counts.

Where vMix documentation disagrees, the current version-specific user guide,
release notes, and product comparison take precedence over older marketing
copy. The baseline currently expects five independent RTMP destinations, eight
overlay channels, eight stinger slots, and up to eight-camera replay.

## 5. Platform contract

Engine and studio targets. These are aims, not support claims: only Linux x64 has
been built and tested, and Windows, macOS and arm64 are in progress.

- Windows 11 and supported Windows Server editions;
- current and previous two major macOS releases on Apple silicon;
- Tier-1 Linux distribution families using Wayland or X11 where necessary.

Control targets:

- the same desktop platforms;
- current Chromium, Firefox, and Safari browsers;
- installable PWA layouts for iPadOS and Android tablets;
- phone layouts for tally, shortcuts, title editing, and guest join.

Hardware and protocol support is capability-based. A project may declare
requirements such as `hardware.decklink.output.key_fill` or
`codec.h265.encoder.10bit`; loading reports missing capabilities before going
on air.

## 6. Functional requirements

The complete catalog is in [feature-parity.md](feature-parity.md). The system
must provide these cross-cutting behaviors:

1. Any visible input can be addressed by stable UUID, human name, or current
   ordinal.
2. Any operator action has a typed command and a corresponding state event.
3. State-changing commands carry an idempotency key and optional expected
   revision.
4. Live values such as faders can be coalesced without starving discrete
   commands such as Cut or Stop Recording.
5. Project mutations autosave to a journal without blocking the media graph.
6. Inputs and outputs expose health, format, latency, dropped frames, queue
   depth, and last error.
7. Resources are hot-pluggable where the underlying API allows it.
8. The application distinguishes configuration state, desired runtime state,
   and observed runtime state.
9. On-air operations that can interrupt all outputs require an explicit
   confirmation policy; automation clients can use preauthorized scopes.
10. A failed source displays a configured fallback while retaining its routing,
    title, and recovery settings.

## 7. Non-functional requirements

### Real time

- The compositor uses the output clock, not UI cadence.
- Audio callbacks must not allocate, lock a contended mutex, perform filesystem
  I/O, log synchronously, or wait on control work.
- Queues are bounded and have an explicit late-frame/drop policy.
- Pictures are drawn on the GPU. The CPU renderer is the reference and the
  fallback. Today every picture on air is drawn by the CPU renderer
  ([gpu-and-rendering.md](gpu-and-rendering.md) section 1).
- The engine reports measured glass-to-glass components; it never promises a
  universal latency independent of capture and display hardware.

### Availability

- UI loss must not interrupt media.
- A source, encoder, plugin, or client failure is isolated when practical.
- Recorders use fragmented/fault-tolerant containers or periodic finalization.
- The project journal can restore the last acknowledged command sequence.
  Normal appends and checkpoints run on a worker. Some control paths still
  wait for the result on the show thread, so disk stalls can interrupt the
  picture. See [known faults](../blood-architecture.md#71-known-faults).

### Portability

- Core domain, protocol, project, graph planning, and most DSP contain no OS
  types.
- Platform SDK code lives behind capability-oriented service interfaces.
- OS and vendor code stays in the packages that own it.

### Operability

- Structured logs, metrics, traces, crash reports, and support bundles redact
  secrets.
- A statistics view exposes render time, GPU memory pressure, sync error,
  encode delay, network loss, disk latency, and thermal throttling where
  available.
- The engine exposes liveness and readiness separately.

### Accessibility and localization

- All critical commands are keyboard reachable.
- Colors are supplemented with labels/icons; tally colors are configurable.
- The browser client uses semantic DOM controls.
- User-facing text shall be localized through message catalogs, not embedded in
  domain code. English and Spanish are shipped. At the last count 148 of 7,325
  Studio texts had no Spanish. The Arabic catalog is a machine draft without
  Studio's texts. No native speaker has reviewed either.

## 8. Parity policy

Each feature has:

- a stable ID;
- priority: `P0` foundation, `P1` professional core, `P2` full parity, or `P3`
  ecosystem enhancement;
- applicable platforms and required capability;
- an observable acceptance test; and
- a status in the compatibility ledger.

Equivalent behavior is acceptable when the original integration is proprietary.
A standards-based remote guest workflow satisfies the meeting row; a named
third-party service integration remains incomplete until an authorized adapter
ships. Open standards cover AV-over-IP (OMT), streaming (RTMP/RTMPS/SRT),
browser guests (WebRTC), plugins (FreeMix's plugin ABI), and capture/output
(FreeMix's I/O contracts), so no vendor SDK or license is needed for those
rows. Vendor protocols such as NDI may be added beside them as optional
runtime-loaded adapters (section 9); they never replace the open path.

## 9. Legal and licensing constraints

- FFmpeg configuration and redistribution must be reviewed per shipped codec,
  platform, and distribution model.
- Third-party hardware, AV-over-IP, and service integrations (NDI, Blackmagic
  DeckLink, AJA, and similar) may live in-tree as optional runtime-loaded
  vendor adapters ([platform-portability.md](platform-portability.md)
  section 4): the vendor's shared library is opened at run time, so no vendor
  SDK, header package, or runtime is needed to build, test, or run the
  workspace, and a machine without the runtime reports the
  capability unsupported. An adapter whose SDK cannot be loaded this way, or
  whose license forbids it, stays out of tree. Vendor types never cross an
  adapter's public API.
- A vendor adapter ships only after its license, trademark, and
  redistribution terms are reviewed, and carries the required attribution
  (for NDI: a link to ndi.video where NDI is used and the "NDI® is a
  registered trademark of Vizrt NDI AB" notice). Bundled vendor runtimes go
  in the application's own directory and in the third-party notice/SBOM.
- FreeMix's own OMT transport, plugin interface, and I/O contracts are in the
  tree, need no third-party license, and remain the default, so no NDI, VST3, or AV-over-IP license
  is required for any core workflow.
- H.264, HEVC, AAC, MPEG-2, and other patent-encumbered formats require a
  distribution and territory assessment.
- Product branding, templates, media, and UI must be original.
- GPL components must not be accidentally linked into a distribution intended
  to use a permissive or commercial license.

## 10. Terminology

| Term | Meaning |
|---|---|
| Input | A source instance with runtime, video, audio, transform, and routing state |
| Source | An adapter that produces timed video, audio, or data |
| Mix | A preview/program switcher; the main mix produces Program |
| Layer | A composited visual node inside an input or scene |
| Overlay | An independently controlled keyed layer above a mix output |
| Bus | An independently mixed audio destination |
| Output | A timed video/audio rendition routed to display, hardware, network, or storage |
| Project | Declarative production configuration and durable editor state |
| Session | Runtime realization of a project, including transient health and clocks |
| Capability | A discovered feature with version, limits, and constraints |
